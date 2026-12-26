//! Automatic update checker and SHA-256-verified installer downloader for GitHub Releases.
//!
//! Strictly enforces HTTPS + GitHub host allowlists on every redirect hop, validates release
//! page URLs and installer filenames, never inherits ambient system proxies silently, and
//! fails closed if no SHA-256 checksum is published for an installer asset.

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::header::{ACCEPT, HeaderMap, HeaderValue, USER_AGENT};
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::fs::OpenOptions;
use tokio::io::AsyncWriteExt;
use url::Url;

use crate::arch::{CoreError, CoreResult};
use crate::downloader::parse_checksum_file;

pub const GITHUB_REPO_OWNER: &str = "Asanagl";
pub const GITHUB_REPO_NAME: &str = "Tinsley-VM";
pub const GITHUB_RELEASES_PAGE_URL: &str = "https://github.com/Asanagl/Tinsley-VM/releases";
pub const GITHUB_API_BASE: &str = "https://api.github.com";

const MAX_REDIRECT_HOPS: usize = 8;
const MAX_RELEASES_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHECKSUM_BYTES: usize = 256 * 1024;
const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;
const PROGRESS_MIN_BYTES: u64 = 64 * 1024;
const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(100);
const DEFAULT_API_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

const ALLOWED_GITHUB_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum PrereleaseIdent {
    Numeric(u64),
    Alpha(String),
}

impl Ord for PrereleaseIdent {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (PrereleaseIdent::Numeric(a), PrereleaseIdent::Numeric(b)) => a.cmp(b),
            // SemVer 2.0 §11.4.3: numeric identifiers always have lower precedence than non-numeric.
            (PrereleaseIdent::Numeric(_), PrereleaseIdent::Alpha(_)) => Ordering::Less,
            (PrereleaseIdent::Alpha(_), PrereleaseIdent::Numeric(_)) => Ordering::Greater,
            (PrereleaseIdent::Alpha(a), PrereleaseIdent::Alpha(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PrereleaseIdent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Strict SemVer 2.0 version parser/comparator (ignores optional leading `v`/`V` and `+build`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    prerelease: Vec<PrereleaseIdent>,
}

impl ParsedSemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let stripped = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let without_build = stripped.split('+').next()?;
        let (core, pre_str) = match without_build.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (without_build, None),
        };
        let mut core_parts = core.split('.');
        let major: u64 = core_parts.next()?.parse().ok()?;
        let minor: u64 = core_parts.next()?.parse().ok()?;
        let patch: u64 = core_parts.next()?.parse().ok()?;
        if core_parts.next().is_some() {
            return None;
        }
        let mut prerelease = Vec::new();
        if let Some(p) = pre_str {
            if p.is_empty() {
                return None;
            }
            for seg in p.split('.') {
                if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return None;
                }
                if seg.bytes().all(|b| b.is_ascii_digit()) {
                    prerelease.push(PrereleaseIdent::Numeric(seg.parse().ok()?));
                } else {
                    prerelease.push(PrereleaseIdent::Alpha(seg.to_string()));
                }
            }
        }
        Some(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }

    pub fn display_version(&self) -> String {
        if self.prerelease.is_empty() {
            format!("{}.{}.{}", self.major, self.minor, self.patch)
        } else {
            let pre: Vec<String> = self
                .prerelease
                .iter()
                .map(|ident| match ident {
                    PrereleaseIdent::Numeric(n) => n.to_string(),
                    PrereleaseIdent::Alpha(s) => s.clone(),
                })
                .collect();
            format!(
                "{}.{}.{}-{}",
                self.major,
                self.minor,
                self.patch,
                pre.join(".")
            )
        }
    }
}

impl Ord for ParsedSemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)) {
            Ordering::Equal => match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                (true, true) => Ordering::Equal,
                // SemVer 2.0 §11.3: pre-release has lower precedence than normal version.
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.prerelease.iter().zip(other.prerelease.iter()) {
                        let c = a.cmp(b);
                        if c != Ordering::Equal {
                            return c;
                        }
                    }
                    self.prerelease.len().cmp(&other.prerelease.len())
                }
            },
            ord => ord,
        }
    }
}

impl PartialOrd for ParsedSemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Returns `true` when `candidate` is a valid SemVer strictly newer than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (ParsedSemVer::parse(current), ParsedSemVer::parse(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

/// Return `true` only for HTTPS URLs without userinfo targeting allowlisted GitHub hosts.
pub fn is_allowed_github_url(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    is_allowed_github_parsed_url(&url)
}

fn is_allowed_github_parsed_url(url: &Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    ALLOWED_GITHUB_HOSTS
        .iter()
        .any(|allowed| host.eq_ignore_ascii_case(allowed))
}

fn is_allowed_loopback_test_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.host_str(), Some("127.0.0.1") | Some("localhost"))
}

/// Return `true` only for HTTPS `github.com` release pages under this repository.
pub fn is_allowed_github_release_page_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let Ok(url) = Url::parse(trimmed) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if !url
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("github.com"))
    {
        return false;
    }
    let path = url.path();
    if path.contains("..") || path.contains('\\') {
        return false;
    }
    let expected_prefix = format!("/{GITHUB_REPO_OWNER}/{GITHUB_REPO_NAME}/releases");
    path.eq_ignore_ascii_case(&expected_prefix)
        || (path.len() > expected_prefix.len()
            && path[..expected_prefix.len()].eq_ignore_ascii_case(&expected_prefix)
            && path.as_bytes()[expected_prefix.len()] == b'/')
}

/// Strictly validate the NSIS installer asset filename (`Tinsley-VM_*_x64-setup.exe`).
pub fn sanitize_installer_filename(name: &str) -> CoreResult<String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-'))
    {
        return Err(CoreError::ConfigError(format!(
            "invalid update installer filename: `{trimmed}`"
        )));
    }
    if !trimmed.starts_with("Tinsley-VM_") || !trimmed.ends_with("_x64-setup.exe") {
        return Err(CoreError::ConfigError(format!(
            "unexpected update installer filename: `{trimmed}`"
        )));
    }
    Ok(trimmed.to_string())
}

fn sanitize_tag_dir_name(tag: &str) -> String {
    let cleaned: String = tag
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').trim_matches('_');
    if trimmed.is_empty() {
        "release".to_string()
    } else if trimmed.len() > 64 {
        trimmed[..64].to_string()
    } else {
        trimmed.to_string()
    }
}

fn parse_github_digest_sha256(digest: Option<&str>) -> Option<String> {
    let raw = digest?.trim();
    let hex_part = raw
        .strip_prefix("sha256:")
        .or_else(|| raw.strip_prefix("SHA256:"))?;
    if hex_part.len() == 64 && hex_part.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(hex_part.to_ascii_lowercase())
    } else {
        None
    }
}

/// Resolved GitHub Release metadata for an available newer version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubUpdateInfo {
    pub tag_name: String,
    pub version: String,
    pub name: String,
    pub notes: Option<String>,
    pub pub_date: Option<String>,
    pub html_url: String,
    pub prerelease: bool,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub asset_size: Option<u64>,
    pub asset_digest_sha256: Option<String>,
    pub checksums_url: Option<String>,
}

/// Downloaded and SHA-256-verified installer metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadedUpdateInstaller {
    pub version: String,
    pub tag_name: String,
    pub installer_path: PathBuf,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseDto {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    assets: Vec<GithubAssetDto>,
}

#[derive(Debug, Deserialize)]
struct GithubAssetDto {
    name: String,
    #[serde(default)]
    size: u64,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

fn build_updater_http_client(
    proxy_port: Option<u16>,
    total_timeout: Duration,
    allow_loopback_http: bool,
) -> CoreResult<reqwest::Client> {
    let mut headers = HeaderMap::new();
    headers.insert(
        USER_AGENT,
        HeaderValue::from_static(concat!("Tinsley-VM/", env!("CARGO_PKG_VERSION"))),
    );

    let redirect_policy = Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECT_HOPS {
            return attempt.error("too many redirects while contacting GitHub Releases");
        }
        let next = attempt.url();
        let allowed = is_allowed_github_parsed_url(next)
            || (allow_loopback_http && is_allowed_loopback_test_url(next));
        if !allowed {
            return attempt.error("blocked redirect to untrusted host or non-HTTPS URL");
        }
        attempt.follow()
    });

    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .default_headers(headers)
        .connect_timeout(Duration::from_secs(10))
        .timeout(total_timeout)
        .redirect(redirect_policy);

    if let Some(port) = proxy_port {
        if port == 0 {
            return Err(CoreError::DownloadError(
                "updater proxy port must be 1..=65535".into(),
            ));
        }
        let proxy_url = format!("http://127.0.0.1:{port}");
        let proxy = reqwest::Proxy::all(&proxy_url)
            .map_err(|e| CoreError::DownloadError(format!("invalid proxy `{proxy_url}`: {e}")))?;
        builder = builder.proxy(proxy);
    }

    builder
        .build()
        .map_err(|e| CoreError::DownloadError(format!("failed to build updater HTTP client: {e}")))
}

async fn read_body_capped(mut resp: reqwest::Response, max_bytes: usize) -> CoreResult<Vec<u8>> {
    if let Some(cl) = resp.content_length()
        && cl > max_bytes as u64
    {
        return Err(CoreError::DownloadError(format!(
            "response body exceeded {max_bytes} byte safety limit"
        )));
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| {
        CoreError::DownloadError(format!("failed to read GitHub Releases response: {e}"))
    })? {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(CoreError::DownloadError(format!(
                "response body exceeded {max_bytes} byte safety limit"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Check GitHub Releases for a newer version than `current_version`.
pub async fn check_github_release_update(
    current_version: &str,
    include_prereleases: bool,
    proxy_port: Option<u16>,
) -> CoreResult<Option<GithubUpdateInfo>> {
    check_github_release_update_with_base(
        GITHUB_API_BASE,
        current_version,
        include_prereleases,
        proxy_port,
        false,
    )
    .await
}

async fn check_github_release_update_with_base(
    api_base: &str,
    current_version: &str,
    include_prereleases: bool,
    proxy_port: Option<u16>,
    allow_loopback_http: bool,
) -> CoreResult<Option<GithubUpdateInfo>> {
    let client = build_updater_http_client(proxy_port, DEFAULT_API_TIMEOUT, allow_loopback_http)?;
    let url = format!(
        "{}/repos/{}/{}/releases?per_page=15",
        api_base.trim_end_matches('/'),
        GITHUB_REPO_OWNER,
        GITHUB_REPO_NAME
    );

    let resp = client
        .get(&url)
        .header(ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await
        .map_err(|e| CoreError::DownloadError(format!("GitHub update check failed: {e}")))?;

    let status = resp.status();
    if !status.is_success() {
        return Err(CoreError::DownloadError(format!(
            "GitHub Releases API returned HTTP {status}"
        )));
    }

    let bytes = read_body_capped(resp, MAX_RELEASES_JSON_BYTES).await?;
    let releases: Vec<GithubReleaseDto> = serde_json::from_slice(&bytes).map_err(|e| {
        CoreError::DownloadError(format!("failed to parse GitHub Releases JSON: {e}"))
    })?;

    let current_parsed = ParsedSemVer::parse(current_version).ok_or_else(|| {
        CoreError::ConfigError(format!("invalid current version: {current_version}"))
    })?;

    let mut best: Option<(ParsedSemVer, GithubReleaseDto)> = None;
    for rel in releases {
        if rel.draft {
            continue;
        }
        if rel.prerelease && !include_prereleases {
            continue;
        }
        let Some(parsed) = ParsedSemVer::parse(&rel.tag_name) else {
            continue;
        };
        if parsed <= current_parsed {
            continue;
        }
        match &best {
            Some((best_ver, _)) if parsed <= *best_ver => {}
            _ => best = Some((parsed, rel)),
        }
    }

    let Some((ver, rel)) = best else {
        return Ok(None);
    };

    let url_ok = |u: &str| {
        if is_allowed_github_url(u) {
            true
        } else if allow_loopback_http {
            Url::parse(u).is_ok_and(|p| is_allowed_loopback_test_url(&p))
        } else {
            false
        }
    };

    let mut asset_name: Option<String> = None;
    let mut asset_url: Option<String> = None;
    let mut asset_size: Option<u64> = None;
    let mut asset_digest_sha256: Option<String> = None;
    let mut checksums_url: Option<String> = None;

    for asset in &rel.assets {
        if asset.name.eq_ignore_ascii_case("SHA256SUMS.txt") && url_ok(&asset.browser_download_url)
        {
            checksums_url = Some(asset.browser_download_url.clone());
            continue;
        }
        if asset_name.is_none()
            && let Ok(valid_name) = sanitize_installer_filename(&asset.name)
            && url_ok(&asset.browser_download_url)
        {
            asset_name = Some(valid_name);
            asset_url = Some(asset.browser_download_url.clone());
            asset_size = if asset.size > 0 {
                Some(asset.size)
            } else {
                None
            };
            asset_digest_sha256 = parse_github_digest_sha256(asset.digest.as_deref());
        }
    }

    let html_url = rel
        .html_url
        .as_deref()
        .filter(|u| is_allowed_github_release_page_url(u))
        .unwrap_or(GITHUB_RELEASES_PAGE_URL)
        .to_string();

    let notes = rel
        .body
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty());

    let display_name = rel
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| rel.tag_name.clone());

    Ok(Some(GithubUpdateInfo {
        tag_name: rel.tag_name,
        version: ver.display_version(),
        name: display_name,
        notes,
        pub_date: rel.published_at,
        html_url,
        prerelease: rel.prerelease,
        asset_name,
        asset_url,
        asset_size,
        asset_digest_sha256,
        checksums_url,
    }))
}

/// Download a GitHub Release NSIS installer into `dest_dir/<tag>/` and verify its SHA-256
/// checksum (fails closed if neither `SHA256SUMS.txt` nor an asset `sha256:` digest exists).
pub async fn download_and_verify_github_installer<F>(
    dest_dir: &Path,
    info: &GithubUpdateInfo,
    proxy_port: Option<u16>,
    on_progress: F,
) -> CoreResult<DownloadedUpdateInstaller>
where
    F: FnMut(&str, u64, Option<u64>),
{
    download_and_verify_github_installer_inner(dest_dir, info, proxy_port, false, on_progress).await
}

async fn download_and_verify_github_installer_inner<F>(
    dest_dir: &Path,
    info: &GithubUpdateInfo,
    proxy_port: Option<u16>,
    allow_loopback_http: bool,
    mut on_progress: F,
) -> CoreResult<DownloadedUpdateInstaller>
where
    F: FnMut(&str, u64, Option<u64>),
{
    let raw_name = info.asset_name.as_deref().ok_or_else(|| {
        CoreError::DownloadError("release has no Windows NSIS installer asset".into())
    })?;
    let asset_name = sanitize_installer_filename(raw_name)?;
    let asset_url = info.asset_url.as_deref().ok_or_else(|| {
        CoreError::DownloadError("release installer download URL is missing".into())
    })?;

    let url_ok = |u: &str| {
        if is_allowed_github_url(u) {
            true
        } else if allow_loopback_http {
            Url::parse(u).is_ok_and(|p| is_allowed_loopback_test_url(&p))
        } else {
            false
        }
    };
    if !url_ok(asset_url) {
        return Err(CoreError::DownloadError(format!(
            "blocked untrusted installer URL: {asset_url}"
        )));
    }

    let client =
        build_updater_http_client(proxy_port, DEFAULT_DOWNLOAD_TIMEOUT, allow_loopback_http)?;

    // Resolve expected SHA-256 strictly before trusting any downloaded bytes.
    let expected_sha = if let Some(checksums_url) = info.checksums_url.as_deref() {
        if !url_ok(checksums_url) {
            return Err(CoreError::DownloadError(format!(
                "blocked untrusted SHA256SUMS URL: {checksums_url}"
            )));
        }
        let resp = client.get(checksums_url).send().await.map_err(|e| {
            CoreError::DownloadError(format!("failed to fetch SHA256SUMS.txt: {e}"))
        })?;
        if !resp.status().is_success() {
            return Err(CoreError::DownloadError(format!(
                "SHA256SUMS.txt returned HTTP {}",
                resp.status()
            )));
        }
        let raw = read_body_capped(resp, MAX_CHECKSUM_BYTES).await?;
        let text = String::from_utf8(raw).map_err(|e| {
            CoreError::DownloadError(format!("SHA256SUMS.txt is not valid UTF-8: {e}"))
        })?;
        let (_, sha) = parse_checksum_file(&text, &asset_name, "SHA256").ok_or_else(|| {
            CoreError::DownloadError(format!(
                "SHA256SUMS.txt does not contain a SHA-256 entry for {asset_name}"
            ))
        })?;
        sha
    } else if let Some(digest) = info.asset_digest_sha256.as_deref() {
        let lower = digest.trim().to_ascii_lowercase();
        if lower.len() != 64 || !lower.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(CoreError::DownloadError(
                "release asset SHA-256 digest is malformed".into(),
            ));
        }
        lower
    } else {
        return Err(CoreError::DownloadError(
            "release has no SHA-256 checksum (SHA256SUMS.txt or asset digest); refusing to install unverified binary".into(),
        ));
    };

    let release_dir = dest_dir.join(sanitize_tag_dir_name(&info.tag_name));
    fs::create_dir_all(&release_dir)?;
    let final_path = release_dir.join(&asset_name);
    let part_path = release_dir.join(format!("{asset_name}.part"));

    let resp = client.get(asset_url).send().await.map_err(|e| {
        CoreError::DownloadError(format!("failed to download update installer: {e}"))
    })?;
    if !resp.status().is_success() {
        return Err(CoreError::DownloadError(format!(
            "installer download returned HTTP {}",
            resp.status()
        )));
    }
    let total_bytes = resp.content_length().or(info.asset_size);
    if let Some(total) = total_bytes
        && total > MAX_INSTALLER_BYTES
    {
        return Err(CoreError::DownloadError(format!(
            "installer size ({total} bytes) exceeds 512 MiB safety limit"
        )));
    }

    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&part_path)
        .await?;

    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_reported_bytes: u64 = 0;
    let mut last_reported_at = Instant::now();
    let mut stream = resp.bytes_stream();

    while let Some(chunk_res) = stream.next().await {
        let chunk = match chunk_res {
            Ok(c) => c,
            Err(e) => {
                drop(file);
                let _ = fs::remove_file(&part_path);
                return Err(CoreError::DownloadError(format!(
                    "installer download interrupted: {e}"
                )));
            }
        };
        let next_total = downloaded.saturating_add(chunk.len() as u64);
        if next_total > MAX_INSTALLER_BYTES {
            drop(file);
            let _ = fs::remove_file(&part_path);
            return Err(CoreError::DownloadError(
                "installer download exceeded 512 MiB safety limit".into(),
            ));
        }
        if let Err(e) = file.write_all(&chunk).await {
            drop(file);
            let _ = fs::remove_file(&part_path);
            return Err(e.into());
        }
        hasher.update(&chunk);
        downloaded = next_total;

        let now = Instant::now();
        if downloaded.saturating_sub(last_reported_bytes) >= PROGRESS_MIN_BYTES
            || now.duration_since(last_reported_at) >= PROGRESS_MIN_INTERVAL
        {
            on_progress("downloading", downloaded, total_bytes);
            last_reported_bytes = downloaded;
            last_reported_at = now;
        }
    }

    if let Err(e) = file.flush().await {
        drop(file);
        let _ = fs::remove_file(&part_path);
        return Err(e.into());
    }
    drop(file);

    on_progress("downloading", downloaded, total_bytes.or(Some(downloaded)));
    on_progress("verifying", downloaded, Some(downloaded));

    let actual_sha = hex::encode(hasher.finalize());
    if !actual_sha.eq_ignore_ascii_case(&expected_sha) {
        let _ = fs::remove_file(&part_path);
        return Err(CoreError::HashMismatch {
            artifact: asset_name,
            expected: expected_sha,
            actual: actual_sha,
        });
    }

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&part_path, &final_path)?;

    Ok(DownloadedUpdateInstaller {
        version: info.version.clone(),
        tag_name: info.tag_name.clone(),
        installer_path: final_path,
        sha256: actual_sha,
        size_bytes: downloaded,
    })
}

/// Remove cached update installer directories whose SemVer is `<= current_version`.
pub fn cleanup_stale_update_files(updates_dir: &Path, current_version: &str) {
    let Some(cur) = ParsedSemVer::parse(current_version) else {
        return;
    };
    let Ok(entries) = fs::read_dir(updates_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Some(dir_ver) = ParsedSemVer::parse(name)
            && dir_ver <= cur
        {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_http_server(
        routes: Vec<(String, &'static str, &'static str, Vec<u8>)>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let routes_clone = routes.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                    if let Some((_, status, content_type, body)) =
                        routes_clone.iter().find(|(p, _, _, _)| p == path)
                    {
                        let hdr = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(body).await;
                    } else {
                        let msg = b"not found";
                        let hdr = format!(
                            "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            msg.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(msg).await;
                    }
                });
            }
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn semver_precedence_and_edge_cases() {
        assert!(is_newer_version("0.3.0-beta.1", "0.3.0-beta.2"));
        assert!(is_newer_version("0.3.0-beta.2", "0.3.0-beta.10"));
        assert!(is_newer_version("0.3.0-beta.10", "0.3.0-rc.1"));
        assert!(is_newer_version("0.3.0-rc.1", "0.3.0"));
        assert!(is_newer_version("v0.3.0", "v0.3.1"));
        assert!(is_newer_version("0.3.0", "0.3.1+build.42"));
        assert!(!is_newer_version("0.3.0", "0.3.0"));
        assert!(!is_newer_version("0.3.1", "0.3.0"));
        assert!(!is_newer_version("0.3.0", "0.3.0-beta.99"));
        assert!(!is_newer_version("0.3.0", "not-a-semver"));
    }

    #[test]
    fn github_url_allowlist_and_filename_validation() {
        assert!(is_allowed_github_url(
            "https://api.github.com/repos/Asanagl/Tinsley-VM/releases"
        ));
        assert!(is_allowed_github_url(
            "https://objects.githubusercontent.com/some/asset.exe"
        ));
        assert!(!is_allowed_github_url(
            "http://github.com/Asanagl/Tinsley-VM/releases"
        ));
        assert!(!is_allowed_github_url(
            "https://github.com.evil.example/releases"
        ));
        assert!(!is_allowed_github_url(
            "https://user:pass@github.com/Asanagl/Tinsley-VM/releases"
        ));

        assert!(is_allowed_github_release_page_url(
            "https://github.com/Asanagl/Tinsley-VM/releases"
        ));
        assert!(is_allowed_github_release_page_url(
            "https://github.com/Asanagl/Tinsley-VM/releases/tag/v0.3.1"
        ));
        assert!(!is_allowed_github_release_page_url(
            "https://github.com/other/repo/releases/tag/v0.3.1"
        ));
        assert!(!is_allowed_github_release_page_url(
            "https://github.com/Asanagl/Tinsley-VM/releases/../settings"
        ));
        assert!(!is_allowed_github_release_page_url(
            "https://evil.example/Asanagl/Tinsley-VM/releases"
        ));

        assert_eq!(
            sanitize_installer_filename("Tinsley-VM_0.3.1_x64-setup.exe").unwrap(),
            "Tinsley-VM_0.3.1_x64-setup.exe"
        );
        assert!(sanitize_installer_filename("../Tinsley-VM_0.3.1_x64-setup.exe").is_err());
        assert!(sanitize_installer_filename("evil.exe").is_err());
    }

    #[tokio::test]
    async fn check_filters_draft_and_prerelease_and_picks_latest() {
        let releases_json = serde_json::json!([
            {
                "tag_name": "v0.4.0",
                "draft": true,
                "prerelease": false,
                "assets": []
            },
            {
                "tag_name": "v0.3.2-beta.1",
                "name": "Tinsley-VM v0.3.2-beta.1",
                "body": "Beta notes",
                "draft": false,
                "prerelease": true,
                "published_at": "2026-12-26T00:00:00Z",
                "html_url": "https://github.com/Asanagl/Tinsley-VM/releases/tag/v0.3.2-beta.1",
                "assets": [
                    {
                        "name": "Tinsley-VM_0.3.2_x64-setup.exe",
                        "size": 1024,
                        "browser_download_url": "https://github.com/Asanagl/Tinsley-VM/releases/download/v0.3.2-beta.1/Tinsley-VM_0.3.2_x64-setup.exe",
                        "digest": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                    }
                ]
            },
            {
                "tag_name": "v0.3.1",
                "name": "Tinsley-VM v0.3.1",
                "body": "Stable fixes",
                "draft": false,
                "prerelease": false,
                "published_at": "2026-12-25T00:00:00Z",
                "html_url": "https://evil.example/hijack",
                "assets": [
                    {
                        "name": "Tinsley-VM_0.3.1_x64-setup.exe",
                        "size": 2048,
                        "browser_download_url": "https://github.com/Asanagl/Tinsley-VM/releases/download/v0.3.1/Tinsley-VM_0.3.1_x64-setup.exe"
                    },
                    {
                        "name": "SHA256SUMS.txt",
                        "size": 100,
                        "browser_download_url": "https://github.com/Asanagl/Tinsley-VM/releases/download/v0.3.1/SHA256SUMS.txt"
                    }
                ]
            }
        ])
        .to_string()
        .into_bytes();

        let (base, server) = spawn_mock_http_server(vec![(
            "/repos/Asanagl/Tinsley-VM/releases?per_page=15".to_string(),
            "200 OK",
            "application/json",
            releases_json,
        )])
        .await;

        let stable = check_github_release_update_with_base(&base, "0.3.0", false, None, true)
            .await
            .unwrap()
            .expect("expected v0.3.1");
        assert_eq!(stable.version, "0.3.1");
        assert!(!stable.prerelease);
        assert_eq!(stable.html_url, GITHUB_RELEASES_PAGE_URL);
        assert_eq!(
            stable.asset_name.as_deref(),
            Some("Tinsley-VM_0.3.1_x64-setup.exe")
        );
        assert!(stable.checksums_url.is_some());

        let with_pre = check_github_release_update_with_base(&base, "0.3.0", true, None, true)
            .await
            .unwrap()
            .expect("expected v0.3.2-beta.1");
        assert_eq!(with_pre.version, "0.3.2-beta.1");
        assert!(with_pre.prerelease);
        assert_eq!(
            with_pre.asset_digest_sha256.as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );

        let none = check_github_release_update_with_base(&base, "0.3.2", true, None, true)
            .await
            .unwrap();
        assert!(none.is_none());

        server.abort();
    }

    #[tokio::test]
    async fn download_verifies_sha256_fails_closed_and_cleans_mismatch() {
        let payload = b"fake-nsis-installer-bytes-for-test".to_vec();
        let good_sha = hex::encode(Sha256::digest(&payload));
        let good_sums = format!("{good_sha}  Tinsley-VM_0.3.1_x64-setup.exe\n").into_bytes();
        let bad_sums = format!("{}  Tinsley-VM_0.3.1_x64-setup.exe\n", "0".repeat(64)).into_bytes();

        let (base, server) = spawn_mock_http_server(vec![
            (
                "/setup.exe".to_string(),
                "200 OK",
                "application/octet-stream",
                payload.clone(),
            ),
            (
                "/SHA256SUMS.txt".to_string(),
                "200 OK",
                "text/plain",
                good_sums,
            ),
            (
                "/SHA256SUMS-bad.txt".to_string(),
                "200 OK",
                "text/plain",
                bad_sums,
            ),
        ])
        .await;

        let dir = tempfile::tempdir().unwrap();
        let info = GithubUpdateInfo {
            tag_name: "v0.3.1".into(),
            version: "0.3.1".into(),
            name: "v0.3.1".into(),
            notes: None,
            pub_date: None,
            html_url: GITHUB_RELEASES_PAGE_URL.into(),
            prerelease: false,
            asset_name: Some("Tinsley-VM_0.3.1_x64-setup.exe".into()),
            asset_url: Some(format!("{base}/setup.exe")),
            asset_size: Some(payload.len() as u64),
            asset_digest_sha256: None,
            checksums_url: Some(format!("{base}/SHA256SUMS.txt")),
        };

        let mut phases = Vec::new();
        let dl = download_and_verify_github_installer_inner(
            dir.path(),
            &info,
            None,
            true,
            |phase, _, _| phases.push(phase.to_string()),
        )
        .await
        .unwrap();
        assert_eq!(dl.sha256, good_sha);
        assert!(dl.installer_path.is_file());
        assert!(phases.iter().any(|p| p == "downloading"));
        assert!(phases.iter().any(|p| p == "verifying"));

        // Mismatch must return ChecksumMismatch and remove .part file
        let mut bad_info = info.clone();
        bad_info.tag_name = "v0.3.2".into();
        bad_info.version = "0.3.2".into();
        bad_info.checksums_url = Some(format!("{base}/SHA256SUMS-bad.txt"));
        let err = download_and_verify_github_installer_inner(
            dir.path(),
            &bad_info,
            None,
            true,
            |_, _, _| {},
        )
        .await
        .unwrap_err();
        assert!(matches!(err, CoreError::HashMismatch { .. }));
        assert!(
            !dir.path()
                .join("v0.3.2/Tinsley-VM_0.3.1_x64-setup.exe.part")
                .exists()
        );

        // Missing checksum must fail closed
        let mut no_sha_info = info.clone();
        no_sha_info.checksums_url = None;
        no_sha_info.asset_digest_sha256 = None;
        let err = download_and_verify_github_installer_inner(
            dir.path(),
            &no_sha_info,
            None,
            true,
            |_, _, _| {},
        )
        .await
        .unwrap_err();
        assert!(matches!(err, CoreError::DownloadError(_)));

        // Stale directory cleanup removes <= current_version, keeps newer
        let old_dir = dir.path().join("v0.2.9");
        let cur_dir = dir.path().join("v0.3.0");
        let new_dir = dir.path().join("v0.3.5");
        fs::create_dir_all(&old_dir).unwrap();
        fs::create_dir_all(&cur_dir).unwrap();
        fs::create_dir_all(&new_dir).unwrap();
        cleanup_stale_update_files(dir.path(), "0.3.0");
        assert!(!old_dir.exists());
        assert!(!cur_dir.exists());
        assert!(new_dir.exists());

        server.abort();
    }
}
