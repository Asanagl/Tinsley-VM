use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};

#[derive(Parser)]
#[command(name = "xtask", about = "Tinsley-VM developer automation tasks")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Fetch and verify the trimmed QEMU Windows runtime into runtime/qemu/
    FetchRuntime {
        /// Import and verify QEMU runtime files from a local directory instead of downloading
        #[arg(long)]
        from_local: Option<PathBuf>,
        /// Overwrite existing runtime/qemu/ files even if already present
        #[arg(long)]
        force: bool,
    },
    /// Build Debian 13 base or desktop qcow2 guest image using NoCloud HTTP + qemu-img
    BuildGuest {
        /// Image variant to build
        #[arg(long, value_enum)]
        variant: GuestVariant,
        /// Print the exact pipeline commands and verify prerequisites without booting QEMU
        #[arg(long)]
        dry_run: bool,
        /// Override image version tag (defaults to version in images-manifest.json)
        #[arg(long)]
        version: Option<String>,
        /// Working directory for intermediate downloads and raw disks
        #[arg(long, default_value = "target/build-guest")]
        work_dir: PathBuf,
        /// Output directory for compressed qcow2 images
        #[arg(long, default_value = "target/images")]
        out_dir: PathBuf,
    },
    /// Verify packaging readiness (manifests, runtime/qemu, Tauri & UI build artifacts)
    Bundle {
        /// Only check readiness without invoking tauri build
        #[arg(long, default_value_t = true)]
        check_only: bool,
    },
    /// Stage and package Tinsley-VM as an MSIX app package using Windows SDK makeappx.exe
    PackageMsix {
        /// MSIX Package Identity Name
        #[arg(long, default_value = "Asanagl.TinsleyVM")]
        identity_name: String,
        /// MSIX Publisher DN (e.g. "CN=Tinsley-VM-Dev")
        #[arg(long, default_value = "CN=Tinsley-VM-Dev")]
        publisher: String,
        /// Display name shown in Start Menu / Store
        #[arg(long, default_value = "Tinsley-VM")]
        display_name: String,
        /// Publisher display name
        #[arg(long, default_value = "Tinsley-VM")]
        publisher_display_name: String,
        /// 4-part MSIX version (e.g. 0.3.1.0)
        #[arg(long, default_value = "0.3.1.0")]
        version: String,
        /// Optional PFX certificate path for signtool.exe
        #[arg(long)]
        pfx: Option<PathBuf>,
        /// Optional PFX password
        #[arg(long)]
        pfx_password: Option<String>,
        /// Optional certificate SHA-1 thumbprint in CurrentUser/LocalMachine store
        #[arg(long)]
        cert_sha1: Option<String>,
        /// Create/use a local self-signed dev certificate and sign the MSIX
        #[arg(long)]
        self_sign_dev: bool,
    },
    /// Stage and package a self-contained portable zip distribution
    PackagePortable {
        /// Portable version tag (e.g. 0.3.1)
        #[arg(long, default_value = "0.3.1")]
        version: String,
    },
    /// Package verified runtime/qemu/ into target/bundle/qemu-windows-amd64-<ver>.zip and print SHA-256
    PackageQemuRuntime,
}

#[derive(Clone, Copy, Debug, ValueEnum, PartialEq, Eq)]
enum GuestVariant {
    Base,
    Desktop,
}

impl GuestVariant {
    fn as_str(self) -> &'static str {
        match self {
            GuestVariant::Base => "base",
            GuestVariant::Desktop => "desktop",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DependenciesManifest {
    qemu_runtime: QemuRuntimeDep,
    debian13_generic_cloud: DebianCloudDep,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QemuRuntimeDep {
    version: String,
    source_commit: String,
    license: String,
    archive_url: String,
    archive_sha256: String,
    required_files: Vec<FileHashSpec>,
    #[serde(default)]
    optional_subdirs: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct FileHashSpec {
    name: String,
    sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DebianCloudDep {
    version: String,
    file: String,
    url: String,
    #[serde(default)]
    mirrors: Vec<String>,
    #[serde(default)]
    sha512_sums_url: Option<String>,
    hash: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeManifest {
    version: String,
    source_commit: String,
    license: String,
    source_mode: String,
    generated_at_unix: u64,
    files: Vec<RuntimeManifestFile>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeManifestFile {
    name: String,
    size_bytes: u64,
    sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImagesManifest {
    schema_version: u32,
    channel: String,
    updated_at: String,
    images: Vec<ImageEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImageEntry {
    id: String,
    #[serde(default)]
    distro: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    variant: String,
    version: String,
    filename: String,
    description: String,
    backing_file: Option<String>,
    format: String,
    compression: String,
    #[serde(default)]
    archive_format: Option<String>,
    virtual_size_bytes: u64,
    size_bytes: u64,
    algorithm: String,
    sha256: String,
    #[serde(default)]
    checksum_url: Option<String>,
    #[serde(default)]
    checksum_filename: Option<String>,
    status: String,
    mirrors: Vec<serde_json::Value>,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let root = repo_root()?;

    match cli.command {
        Commands::FetchRuntime { from_local, force } => {
            cmd_fetch_runtime(&root, from_local.as_deref(), force)
        }
        Commands::BuildGuest {
            variant,
            dry_run,
            version,
            work_dir,
            out_dir,
        } => cmd_build_guest(&root, variant, dry_run, version, &work_dir, &out_dir),
        Commands::Bundle { check_only } => cmd_bundle(&root, check_only),
        Commands::PackageMsix {
            identity_name,
            publisher,
            display_name,
            publisher_display_name,
            version,
            pfx,
            pfx_password,
            cert_sha1,
            self_sign_dev,
        } => cmd_package_msix(
            &root,
            &identity_name,
            &publisher,
            &display_name,
            &publisher_display_name,
            &version,
            pfx.as_deref(),
            pfx_password.as_deref(),
            cert_sha1.as_deref(),
            self_sign_dev,
        ),
        Commands::PackagePortable { version } => cmd_package_portable(&root, &version),
        Commands::PackageQemuRuntime => cmd_package_qemu_runtime(&root),
    }
}

fn repo_root() -> Result<PathBuf> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .map(Path::to_path_buf)
        .context("xtask manifest directory has no parent")
}

fn load_dependencies(root: &Path) -> Result<DependenciesManifest> {
    let path = root.join("dependencies.json");
    let raw =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    serde_json::from_str(&raw).context("failed to parse dependencies.json")
}

fn load_images_manifest(root: &Path) -> Result<ImagesManifest> {
    let path = root.join("images-manifest.json");
    let raw =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    serde_json::from_str(&raw).context("failed to parse images-manifest.json")
}

fn sha256_file(path: &Path) -> Result<(String, u64)> {
    let file = File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let size = file.metadata()?.len();
    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok((hex::encode(hasher.finalize()), size))
}

fn sha512_file(path: &Path) -> Result<String> {
    let file = File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut hasher = Sha512::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &dst_path)?;
        } else {
            fs::copy(entry.path(), dst_path)?;
        }
    }
    Ok(())
}

fn verify_runtime_dir(dir: &Path, spec: &QemuRuntimeDep) -> Result<Vec<RuntimeManifestFile>> {
    let mut verified = Vec::with_capacity(spec.required_files.len());
    for req in &spec.required_files {
        let path = dir.join(&req.name);
        if !path.is_file() {
            bail!("missing required runtime file: {}", path.display());
        }
        let (actual_sha, size_bytes) = sha256_file(&path)?;
        if !actual_sha.eq_ignore_ascii_case(&req.sha256) {
            bail!(
                "SHA-256 mismatch for {}: expected {}, got {}",
                req.name,
                req.sha256,
                actual_sha
            );
        }
        verified.push(RuntimeManifestFile {
            name: req.name.clone(),
            size_bytes,
            sha256: actual_sha,
        });
    }
    Ok(verified)
}

fn cmd_fetch_runtime(root: &Path, from_local: Option<&Path>, force: bool) -> Result<()> {
    let deps = load_dependencies(root)?;
    let dest_dir = root.join("runtime").join("qemu");
    let manifest_path = dest_dir.join("runtime-manifest.json");

    if !force
        && manifest_path.is_file()
        && verify_runtime_dir(&dest_dir, &deps.qemu_runtime).is_ok()
    {
        println!(
            "runtime/qemu/ already verified ({} files). Use --force to re-import.",
            deps.qemu_runtime.required_files.len()
        );
        return Ok(());
    }

    fs::create_dir_all(&dest_dir)?;

    let source_mode = if let Some(local_dir) = from_local {
        if !local_dir.is_dir() {
            bail!(
                "--from-local directory does not exist: {}",
                local_dir.display()
            );
        }
        println!("Verifying local QEMU runtime in {}...", local_dir.display());
        let _ = verify_runtime_dir(local_dir, &deps.qemu_runtime)?;

        for req in &deps.qemu_runtime.required_files {
            fs::copy(local_dir.join(&req.name), dest_dir.join(&req.name))
                .with_context(|| format!("failed to copy {}", req.name))?;
        }
        for extra in ["VERSION", "COPYING", "COPYING.LIB", "README.rst"] {
            let p = local_dir.join(extra);
            if p.is_file() {
                fs::copy(&p, dest_dir.join(extra))?;
            }
        }
        for subdir in &deps.qemu_runtime.optional_subdirs {
            let src_sub = local_dir.join(subdir);
            if src_sub.is_dir() {
                copy_dir_recursive(&src_sub, &dest_dir.join(subdir))?;
            }
        }
        "local".to_string()
    } else {
        if deps.qemu_runtime.archive_sha256 == "PENDING_RUNTIME_ARCHIVE_PUBLISH" {
            bail!(
                "Online QEMU runtime archive ({}) is not yet published (archiveSha256 is pending). \
                 Run `cargo xtask fetch-runtime --from-local <qemu-dir>` to import and verify locally.",
                deps.qemu_runtime.archive_url
            );
        }
        let archive_path = root.join("target").join("qemu-runtime.zip");
        if let Some(parent) = archive_path.parent() {
            fs::create_dir_all(parent)?;
        }
        download_file(&deps.qemu_runtime.archive_url, &archive_path)?;
        let (actual_sha, _) = sha256_file(&archive_path)?;
        if !actual_sha.eq_ignore_ascii_case(&deps.qemu_runtime.archive_sha256) {
            bail!(
                "QEMU runtime archive SHA-256 mismatch: expected {}, got {}",
                deps.qemu_runtime.archive_sha256,
                actual_sha
            );
        }
        extract_zip(&archive_path, &dest_dir)?;
        "online".to_string()
    };

    let verified = verify_runtime_dir(&dest_dir, &deps.qemu_runtime)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    let manifest = RuntimeManifest {
        version: deps.qemu_runtime.version.clone(),
        source_commit: deps.qemu_runtime.source_commit.clone(),
        license: deps.qemu_runtime.license.clone(),
        source_mode,
        generated_at_unix: now,
        files: verified,
    };
    fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)?;
    println!(
        "Wrote {} ({} verified files)",
        manifest_path.display(),
        manifest.files.len()
    );

    for bin in ["qemu-system-x86_64.exe", "qemu-img.exe"] {
        let exe = dest_dir.join(bin);
        let out = Command::new(&exe)
            .arg("--version")
            .output()
            .with_context(|| format!("failed to execute {}", exe.display()))?;
        if !out.status.success() {
            bail!("{} --version failed", bin);
        }
        let first_line = String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .to_string();
        println!("Verified {bin}: {first_line}");
    }

    Ok(())
}

fn download_file(url: &str, dest: &Path) -> Result<()> {
    println!("Downloading {url} -> {}", dest.display());
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(600))
        .build()?;
    let mut resp = client
        .get(url)
        .send()
        .with_context(|| format!("HTTP GET failed for {url}"))?
        .error_for_status()
        .with_context(|| format!("HTTP error status for {url}"))?;
    let mut out = File::create(dest)?;
    std::io::copy(&mut resp, &mut out)?;
    Ok(())
}

fn download_with_mirrors(urls: &[String], dest: &Path) -> Result<()> {
    let mut last_err = None;
    for url in urls {
        match download_file(url, dest) {
            Ok(()) => return Ok(()),
            Err(e) => {
                eprintln!("Mirror failed ({url}): {e:#}");
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no download URLs provided")))
}

fn fetch_live_debian_sha512(sums_url: &str, filename: &str) -> Result<String> {
    println!("Fetching live SHA512SUMS from {sums_url}...");
    let body = reqwest::blocking::get(sums_url)?
        .error_for_status()?
        .text()?;
    for line in body.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(hash), Some(name)) = (parts.next(), parts.next())
            && name == filename
        {
            return Ok(hash.to_string());
        }
    }
    bail!("{} not found in {}", filename, sums_url)
}

fn update_dependencies_debian_hash(root: &Path, new_hash: &str) -> Result<()> {
    let path = root.join("dependencies.json");
    let raw = fs::read_to_string(&path)?;
    let mut json: serde_json::Value = serde_json::from_str(&raw)?;
    if let Some(obj) = json
        .get_mut("debian13GenericCloud")
        .and_then(|v| v.as_object_mut())
    {
        obj.insert(
            "hash".to_string(),
            serde_json::Value::String(new_hash.to_string()),
        );
    }
    fs::write(&path, serde_json::to_string_pretty(&json)?)?;
    println!(
        "Updated {} with latest upstream SHA-512: {}",
        path.display(),
        new_hash
    );
    Ok(())
}

fn cmd_build_guest(
    root: &Path,
    variant: GuestVariant,
    dry_run: bool,
    version_override: Option<String>,
    work_dir: &Path,
    out_dir: &Path,
) -> Result<()> {
    let deps = load_dependencies(root)?;
    let mut images = load_images_manifest(root)?;

    let runtime_dir = root.join("runtime").join("qemu");
    let qemu_bin = runtime_dir.join("qemu-system-x86_64.exe");
    let qemu_img = runtime_dir.join("qemu-img.exe");

    let entry_idx = images
        .images
        .iter()
        .position(|img| {
            img.kind.as_deref().unwrap_or("prebuilt") == "prebuilt"
                && img.variant == variant.as_str()
        })
        .with_context(|| {
            format!(
                "prebuilt variant '{}' not found in images-manifest.json",
                variant.as_str()
            )
        })?;

    let version = version_override.unwrap_or_else(|| images.images[entry_idx].version.clone());
    let base_filename = format!("debian13-base-{version}.qcow2");
    let out_filename = match variant {
        GuestVariant::Base => base_filename.clone(),
        GuestVariant::Desktop => format!("debian13-desktop-{version}.qcow2"),
    };
    let out_path = root.join(out_dir).join(&out_filename);
    let work_abs = root.join(work_dir);

    let guest_img_dir = root.join("guest").join("image");
    let user_data_tpl = guest_img_dir.join("user-data.tpl");
    let packages_file = match variant {
        GuestVariant::Base => guest_img_dir.join("packages-base.txt"),
        GuestVariant::Desktop => guest_img_dir.join("packages-desktop.txt"),
    };
    let finalize_sh = guest_img_dir.join("finalize.sh");
    let agent_dir = root.join("guest").join("agent");

    if dry_run {
        println!(
            "=== build-guest --dry-run (variant: {}) ===",
            variant.as_str()
        );
        println!(
            "Upstream Debian 13 image ({}): {}",
            deps.debian13_generic_cloud.version, deps.debian13_generic_cloud.url
        );
        if !deps.debian13_generic_cloud.mirrors.is_empty() {
            println!(
                "Fallback mirrors: {}",
                deps.debian13_generic_cloud.mirrors.join(", ")
            );
        }
        println!("Expected SHA-512: {}", deps.debian13_generic_cloud.hash);
        println!(
            "QEMU binary: {} (exists: {})",
            qemu_bin.display(),
            qemu_bin.is_file()
        );
        println!(
            "qemu-img binary: {} (exists: {})",
            qemu_img.display(),
            qemu_img.is_file()
        );
        println!(
            "Guest template: {} (exists: {})",
            user_data_tpl.display(),
            user_data_tpl.is_file()
        );
        println!(
            "Packages list: {} (exists: {})",
            packages_file.display(),
            packages_file.is_file()
        );
        println!(
            "Finalize script: {} (exists: {})",
            finalize_sh.display(),
            finalize_sh.is_file()
        );
        println!(
            "Guest agent dir: {} (exists: {})",
            agent_dir.display(),
            agent_dir.is_dir()
        );
        println!(
            "NoCloud HTTP: http://10.0.2.2:<ephemeral_port>/ serving /user-data, /meta-data, /packages.txt, /agent.tar.gz, /finalize.sh via -smbios type=1,serial=ds=nocloud;s=http://10.0.2.2:<port>/"
        );
        match variant {
            GuestVariant::Base => {
                println!(
                    "Convert command: {} convert -c -O qcow2 {} {}",
                    qemu_img.display(),
                    work_abs.join("raw-base.qcow2").display(),
                    out_path.display()
                );
            }
            GuestVariant::Desktop => {
                println!(
                    "Convert command: {} convert -c -O qcow2 -B {} -F qcow2 {} {}",
                    qemu_img.display(),
                    base_filename,
                    work_abs.join("raw-desktop.qcow2").display(),
                    out_path.display()
                );
                println!(
                    "Rebase command: {} rebase -u -b {} -F qcow2 {}",
                    qemu_img.display(),
                    base_filename,
                    out_path.display()
                );
            }
        }
        println!(
            "Manifest update target: {}",
            root.join("images-manifest.json").display()
        );
        return Ok(());
    }

    if !qemu_bin.is_file() || !qemu_img.is_file() {
        bail!(
            "QEMU runtime not found in {}. Run `cargo xtask fetch-runtime` first.",
            runtime_dir.display()
        );
    }

    fs::create_dir_all(&work_abs)?;
    fs::create_dir_all(root.join(out_dir))?;

    let upstream_qcow2 = work_abs.join(&deps.debian13_generic_cloud.file);
    if !upstream_qcow2.is_file() {
        let mut urls = deps.debian13_generic_cloud.mirrors.clone();
        urls.push(deps.debian13_generic_cloud.url.clone());
        download_with_mirrors(&urls, &upstream_qcow2)?;
    }
    let actual_sha512 = sha512_file(&upstream_qcow2)?;
    if !actual_sha512.eq_ignore_ascii_case(&deps.debian13_generic_cloud.hash) {
        let sums_url = deps
            .debian13_generic_cloud
            .sha512_sums_url
            .as_deref()
            .unwrap_or("https://cloud.debian.org/images/cloud/trixie/latest/SHA512SUMS");
        let live_hash = fetch_live_debian_sha512(sums_url, &deps.debian13_generic_cloud.file)?;
        if actual_sha512.eq_ignore_ascii_case(&live_hash) {
            update_dependencies_debian_hash(root, &live_hash)?;
        } else {
            let _ = fs::remove_file(&upstream_qcow2);
            bail!(
                "Upstream Debian 13 SHA-512 mismatch: expected {} (or live {}), got {}",
                deps.debian13_generic_cloud.hash,
                live_hash,
                actual_sha512
            );
        }
    }

    let meta_data = format!(
        "instance-id: tinsley-build-{}-{}\nlocal-hostname: tinsley-build\n",
        variant.as_str(),
        version
    );

    let raw_disk = match variant {
        GuestVariant::Base => {
            let raw = work_abs.join("raw-base.qcow2");
            fs::copy(&upstream_qcow2, &raw)?;
            let status = Command::new(&qemu_img)
                .args(["resize", &raw.to_string_lossy(), "16G"])
                .status()?;
            if !status.success() {
                bail!("qemu-img resize failed");
            }
            raw
        }
        GuestVariant::Desktop => {
            let base_out = root.join(out_dir).join(&base_filename);
            if !base_out.is_file() {
                bail!(
                    "Base image {} must be built before desktop variant",
                    base_out.display()
                );
            }
            let raw = work_abs.join("raw-desktop.qcow2");
            if raw.exists() {
                fs::remove_file(&raw)?;
            }
            let status = Command::new(&qemu_img)
                .args([
                    "create",
                    "-f",
                    "qcow2",
                    "-b",
                    &base_out.to_string_lossy(),
                    "-F",
                    "qcow2",
                    &raw.to_string_lossy(),
                ])
                .status()?;
            if !status.success() {
                bail!("qemu-img create overlay failed");
            }
            raw
        }
    };

    let assets = load_nocloud_assets(root, variant, &work_abs, &meta_data)?;
    run_nocloud_build(&qemu_bin, &raw_disk, &work_abs, assets)?;

    match variant {
        GuestVariant::Base => {
            let status = Command::new(&qemu_img)
                .args([
                    "convert",
                    "-c",
                    "-O",
                    "qcow2",
                    &raw_disk.to_string_lossy(),
                    &out_path.to_string_lossy(),
                ])
                .status()?;
            if !status.success() {
                bail!("qemu-img convert failed for base");
            }
        }
        GuestVariant::Desktop => {
            let base_out = root.join(out_dir).join(&base_filename);
            let status = Command::new(&qemu_img)
                .args([
                    "convert",
                    "-c",
                    "-O",
                    "qcow2",
                    "-B",
                    &base_out.to_string_lossy(),
                    "-F",
                    "qcow2",
                    &raw_disk.to_string_lossy(),
                    &out_path.to_string_lossy(),
                ])
                .status()?;
            if !status.success() {
                bail!("qemu-img convert failed for desktop");
            }
            let rebase = Command::new(&qemu_img)
                .args([
                    "rebase",
                    "-u",
                    "-b",
                    &base_filename,
                    "-F",
                    "qcow2",
                    &out_path.to_string_lossy(),
                ])
                .status()?;
            if !rebase.success() {
                bail!("qemu-img rebase -u failed for desktop");
            }
        }
    }

    let (sha256, size_bytes) = sha256_file(&out_path)?;
    images.images[entry_idx].version = version;
    images.images[entry_idx].filename = out_filename;
    images.images[entry_idx].size_bytes = size_bytes;
    images.images[entry_idx].sha256 = sha256.clone();
    images.images[entry_idx].status = "ready".to_string();

    let manifest_path = root.join("images-manifest.json");
    fs::write(&manifest_path, serde_json::to_string_pretty(&images)?)?;
    println!(
        "Built {} ({} bytes, sha256: {}) and updated {}",
        out_path.display(),
        size_bytes,
        sha256,
        manifest_path.display()
    );
    Ok(())
}

struct NoCloudAssets {
    user_data_tpl: String,
    meta_data: String,
    packages_txt: Option<Vec<u8>>,
    finalize_sh: Option<Vec<u8>>,
    agent_tar_gz: Option<Vec<u8>>,
}

fn load_nocloud_assets(
    root: &Path,
    variant: GuestVariant,
    work_abs: &Path,
    meta_data: &str,
) -> Result<NoCloudAssets> {
    let img_dir = root.join("guest").join("image");
    let tpl_path = img_dir.join("user-data.tpl");
    if !tpl_path.is_file() {
        bail!("Missing {}", tpl_path.display());
    }
    let user_data_tpl = fs::read_to_string(&tpl_path)?;

    let pkg_file = match variant {
        GuestVariant::Base => "packages-base.txt",
        GuestVariant::Desktop => "packages-desktop.txt",
    };
    let pkg_path = img_dir.join(pkg_file);
    let packages_txt = if pkg_path.is_file() {
        Some(fs::read(&pkg_path)?)
    } else {
        None
    };

    let finalize_path = img_dir.join("finalize.sh");
    let finalize_sh = if finalize_path.is_file() {
        Some(fs::read(&finalize_path)?)
    } else {
        None
    };

    let agent_dir = root.join("guest").join("agent");
    let agent_tar_gz = if agent_dir.is_dir() {
        let tar_path = work_abs.join("agent.tar.gz");
        let status = Command::new("tar")
            .args([
                "--exclude=.pytest_cache",
                "--exclude=__pycache__",
                "--exclude=.venv",
                "--exclude=tests",
                "-czf",
                &tar_path.to_string_lossy(),
                "-C",
                &agent_dir.to_string_lossy(),
                ".",
            ])
            .status()
            .context("failed to package guest/agent with tar")?;
        if !status.success() {
            bail!("tar failed packaging guest/agent with status {status}");
        }
        Some(fs::read(&tar_path)?)
    } else {
        None
    };

    Ok(NoCloudAssets {
        user_data_tpl,
        meta_data: meta_data.to_string(),
        packages_txt,
        finalize_sh,
        agent_tar_gz,
    })
}

fn render_user_data_with_port(assets: &NoCloudAssets, port: u16) -> String {
    let base = format!("http://10.0.2.2:{port}");
    let packages_url = assets
        .packages_txt
        .as_ref()
        .map(|_| format!("{base}/packages.txt"))
        .unwrap_or_default();
    let agent_url = assets
        .agent_tar_gz
        .as_ref()
        .map(|_| format!("{base}/agent.tar.gz"))
        .unwrap_or_default();
    let finalize_url = assets
        .finalize_sh
        .as_ref()
        .map(|_| format!("{base}/finalize.sh"))
        .unwrap_or_default();

    assets
        .user_data_tpl
        .replace("{{PACKAGES_FILE_URL}}", &packages_url)
        .replace("{{AGENT_TARBALL_URL}}", &agent_url)
        .replace("{{FINALIZE_URL}}", &finalize_url)
}

fn run_nocloud_build(
    qemu_bin: &Path,
    disk_path: &Path,
    work_abs: &Path,
    assets: NoCloudAssets,
) -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let user_data = render_user_data_with_port(&assets, port).into_bytes();
    let meta_data = assets.meta_data.into_bytes();
    let packages_txt = assets.packages_txt;
    let finalize_sh = assets.finalize_sh;
    let agent_tar_gz = assets.agent_tar_gz;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);

    let server = thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (status, body): (&str, &[u8]) = match path {
                        "/user-data" => ("200 OK", &user_data),
                        "/meta-data" => ("200 OK", &meta_data),
                        "/packages.txt" => match packages_txt.as_deref() {
                            Some(b) => ("200 OK", b),
                            None => ("404 Not Found", b"not found"),
                        },
                        "/finalize.sh" => match finalize_sh.as_deref() {
                            Some(b) => ("200 OK", b),
                            None => ("404 Not Found", b"not found"),
                        },
                        "/agent.tar.gz" => match agent_tar_gz.as_deref() {
                            Some(b) => ("200 OK", b),
                            None => ("404 Not Found", b"not found"),
                        },
                        "/vendor-data" | "/network-config" => ("200 OK", b""),
                        _ => ("404 Not Found", b"not found"),
                    };
                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(body);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(_) => break,
            }
        }
    });

    let smbios = format!("type=1,serial=ds=nocloud;s=http://10.0.2.2:{port}/");
    let serial_log = work_abs.join("build-serial.log");
    let status = Command::new(qemu_bin)
        .args([
            "-name",
            "tinsley-build-guest",
            "-machine",
            "q35",
            "-accel",
            "whpx,kernel-irqchip=off",
            "-accel",
            "tcg",
            "-cpu",
            "max",
            "-smp",
            "4",
            "-m",
            "2048",
            "-vga",
            "none",
            "-display",
            "none",
            "-serial",
            &format!("file:{}", serial_log.display()),
            "-drive",
            &format!("if=virtio,file={},format=qcow2", disk_path.display()),
            "-netdev",
            "user,id=net0,net=10.0.2.0/24,host=10.0.2.2,dns=10.0.2.3",
            "-device",
            "virtio-net-pci,netdev=net0",
            "-smbios",
            &smbios,
        ])
        .status();

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();

    let status = status.context("failed to run QEMU for build-guest")?;
    if !status.success() {
        bail!("QEMU build-guest exited with status {status}");
    }
    Ok(())
}

fn cmd_bundle(root: &Path, check_only: bool) -> Result<()> {
    let deps = load_dependencies(root)?;
    let images = load_images_manifest(root)?;
    let runtime_dir = root.join("runtime").join("qemu");
    let runtime_manifest = runtime_dir.join("runtime-manifest.json");

    println!("Checking Tinsley-VM packaging readiness...");
    println!(
        "  dependencies.json: OK (qemuRuntime v{})",
        deps.qemu_runtime.version
    );
    println!(
        "  images-manifest.json: OK ({} entries)",
        images.images.len()
    );

    verify_runtime_dir(&runtime_dir, &deps.qemu_runtime)
        .context("runtime/qemu verification failed")?;
    if !runtime_manifest.is_file() {
        bail!("missing {}", runtime_manifest.display());
    }
    println!(
        "  runtime/qemu/: OK ({} verified files)",
        deps.qemu_runtime.required_files.len()
    );

    let tauri_conf = root.join("app").join("src-tauri").join("tauri.conf.json");
    let ui_dist = root.join("app").join("ui").join("dist");
    println!(
        "  app/src-tauri/tauri.conf.json: {}",
        if tauri_conf.is_file() {
            "present"
        } else {
            "pending (desktop-ui)"
        }
    );
    println!(
        "  app/ui/dist/: {}",
        if ui_dist.is_dir() {
            "present"
        } else {
            "pending (pnpm build)"
        }
    );

    if !check_only {
        if !tauri_conf.is_file() {
            bail!("Cannot run tauri build: {} not found", tauri_conf.display());
        }
        let status = Command::new("cargo")
            .args(["tauri", "build"])
            .current_dir(root.join("app").join("src-tauri"))
            .status()
            .context("failed to invoke cargo tauri build")?;
        if !status.success() {
            bail!("cargo tauri build failed with status {status}");
        }
    }

    Ok(())
}

fn find_windows_sdk_tool(tool_name: &str) -> Result<PathBuf> {
    let kits_bin = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if !kits_bin.is_dir() {
        bail!(
            "Windows Kits 10 bin directory not found at {}",
            kits_bin.display()
        );
    }
    let mut versions: Vec<PathBuf> = fs::read_dir(&kits_bin)?
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    versions.reverse();
    for ver_dir in versions {
        let candidate = ver_dir.join("x64").join(tool_name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    bail!(
        "{} not found under {}\\*\\x64\\",
        tool_name,
        kits_bin.display()
    )
}

fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn extract_zip(archive_path: &Path, dest_dir: &Path) -> Result<()> {
    let file = File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(rel) = entry.enclosed_name() else {
            continue;
        };
        let out_path = dest_dir.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out_file = File::create(&out_path)?;
            std::io::copy(&mut entry, &mut out_file)?;
        }
    }
    Ok(())
}

fn zip_dir_recursive(src_dir: &Path, zip_path: &Path) -> Result<()> {
    if let Some(parent) = zip_path.parent() {
        fs::create_dir_all(parent)?;
    }
    if zip_path.exists() {
        fs::remove_file(zip_path)?;
    }
    let file = File::create(zip_path)?;
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    fn walk(
        base: &Path,
        current: &Path,
        writer: &mut zip::ZipWriter<File>,
        options: zip::write::SimpleFileOptions,
    ) -> Result<()> {
        let mut entries: Vec<_> = fs::read_dir(current)?.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let rel = path.strip_prefix(base)?;
            let name = rel.to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                writer.add_directory(format!("{name}/"), options)?;
                walk(base, &path, writer, options)?;
            } else {
                writer.start_file(name, options)?;
                let mut f = File::open(&path)?;
                std::io::copy(&mut f, writer)?;
            }
        }
        Ok(())
    }

    walk(src_dir, src_dir, &mut writer, options)?;
    writer.finish()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_package_msix(
    root: &Path,
    identity_name: &str,
    publisher: &str,
    display_name: &str,
    publisher_display_name: &str,
    version: &str,
    pfx: Option<&Path>,
    pfx_password: Option<&str>,
    cert_sha1: Option<&str>,
    self_sign_dev: bool,
) -> Result<()> {
    let deps = load_dependencies(root)?;
    let staging = root.join("target").join("msix-staging");
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(staging.join("Assets"))?;
    fs::create_dir_all(staging.join("runtime").join("qemu"))?;

    // 1. GUI executable
    let tauri_release = root
        .join("app")
        .join("src-tauri")
        .join("target")
        .join("release");
    let gui_src = [
        tauri_release.join("Tinsley-VM.exe"),
        tauri_release.join("tinsley-vm.exe"),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .with_context(|| {
        format!(
            "Release GUI exe not found in {} (build NSIS/Tauri release first)",
            tauri_release.display()
        )
    })?;
    fs::copy(&gui_src, staging.join("Tinsley-VM.exe"))?;

    // 2. CLI executable
    let cli_src = root.join("target").join("release").join("tinsley.exe");
    if !cli_src.is_file() {
        bail!(
            "Release CLI exe not found at {} (run `cargo build --release -p tinsley-cli`)",
            cli_src.display()
        );
    }
    fs::copy(&cli_src, staging.join("tinsley.exe"))?;

    // 3. Verify & stage QEMU runtime + manifests
    let qemu_src = root.join("runtime").join("qemu");
    if !qemu_src.is_dir() {
        bail!("QEMU runtime not found at {}", qemu_src.display());
    }
    verify_runtime_dir(&qemu_src, &deps.qemu_runtime)
        .context("runtime/qemu SHA-256 verification failed before MSIX packaging")?;
    copy_dir_recursive(&qemu_src, &staging.join("runtime").join("qemu"))?;
    fs::copy(
        root.join("images-manifest.json"),
        staging.join("images-manifest.json"),
    )?;
    fs::copy(
        root.join("dependencies.json"),
        staging.join("dependencies.json"),
    )?;

    // 4. Visual assets
    let icons_dir = root.join("app").join("src-tauri").join("icons");
    for asset in [
        "Square44x44Logo.png",
        "Square150x150Logo.png",
        "Wide310x150Logo.png",
        "StoreLogo.png",
    ] {
        let src = icons_dir.join(asset);
        if !src.is_file() {
            bail!("Missing MSIX visual asset: {}", src.display());
        }
        fs::copy(&src, staging.join("Assets").join(asset))?;
    }

    // 5. Render AppxManifest.xml with XML escaping
    let tpl_path = root
        .join("packaging")
        .join("msix")
        .join("AppxManifest.xml.tpl");
    let tpl = fs::read_to_string(&tpl_path)
        .with_context(|| format!("failed to read {}", tpl_path.display()))?;
    let rendered = tpl
        .replace("{{IDENTITY_NAME}}", &xml_escape(identity_name))
        .replace("{{PUBLISHER}}", &xml_escape(publisher))
        .replace("{{DISPLAY_NAME}}", &xml_escape(display_name))
        .replace(
            "{{PUBLISHER_DISPLAY_NAME}}",
            &xml_escape(publisher_display_name),
        )
        .replace("{{VERSION_4PART}}", &xml_escape(version));
    fs::write(staging.join("AppxManifest.xml"), rendered)?;

    // 6. Pack with makeappx.exe
    let makeappx = find_windows_sdk_tool("makeappx.exe")?;
    let out_dir = root.join("target").join("bundle").join("msix");
    fs::create_dir_all(&out_dir)?;
    let short_ver = version.strip_suffix(".0").unwrap_or(version);
    let msix_path = out_dir.join(format!("Tinsley-VM_{short_ver}_x64.msix"));

    println!("Packing MSIX via {}...", makeappx.display());
    let pack_status = Command::new(&makeappx)
        .args([
            "pack",
            "/d",
            &staging.to_string_lossy(),
            "/p",
            &msix_path.to_string_lossy(),
            "/o",
        ])
        .status()
        .context("failed to execute makeappx.exe")?;
    if !pack_status.success() {
        bail!("makeappx.exe pack failed with status {pack_status}");
    }

    // 7. Optional signing
    if pfx.is_some() || cert_sha1.is_some() || self_sign_dev {
        let signtool = find_windows_sdk_tool("signtool.exe")?;
        let mut args: Vec<String> = vec!["sign".into(), "/fd".into(), "SHA256".into()];
        let mut ephemeral_pfx: Option<PathBuf> = None;
        if let Some(pfx_path) = pfx {
            args.push("/f".into());
            args.push(pfx_path.to_string_lossy().into_owned());
            if let Some(pw) = pfx_password {
                args.push("/p".into());
                args.push(pw.to_string());
            }
        } else if let Some(sha1) = cert_sha1 {
            args.push("/sha1".into());
            args.push(sha1.to_string());
        } else if self_sign_dev {
            let cer_out = out_dir.join("tinsley-dev.cer");
            let pfx_tmp = out_dir.join(format!(".tinsley-dev-{}.pfx", std::process::id()));
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let ephemeral_pwd = hex::encode(Sha256::digest(
                format!("tinsley-dev-{nonce}-{}", std::process::id()).as_bytes(),
            ));
            ephemeral_pfx = Some(pfx_tmp.clone());

            const PS_SCRIPT: &str = "\
                $ErrorActionPreference = 'Stop'; \
                $pub = $env:TINSLEY_CERT_PUB; \
                $cer = $env:TINSLEY_CERT_OUT; \
                $pfxOut = $env:TINSLEY_CERT_PFX_OUT; \
                $pfxPwd = $env:TINSLEY_CERT_PFX_PWD; \
                if ([string]::IsNullOrWhiteSpace($pub)) { throw 'TINSLEY_CERT_PUB is empty' }; \
                $rsa = [System.Security.Cryptography.RSA]::Create(2048); \
                $cert = $null; \
                try { \
                  $dn = New-Object System.Security.Cryptography.X509Certificates.X500DistinguishedName($pub); \
                  $req = New-Object System.Security.Cryptography.X509Certificates.CertificateRequest($dn, $rsa, [System.Security.Cryptography.HashAlgorithmName]::SHA256, [System.Security.Cryptography.RSASignaturePadding]::Pkcs1); \
                  $req.CertificateExtensions.Add((New-Object System.Security.Cryptography.X509Certificates.X509BasicConstraintsExtension($false, $false, 0, $false))); \
                  $req.CertificateExtensions.Add((New-Object System.Security.Cryptography.X509Certificates.X509KeyUsageExtension([System.Security.Cryptography.X509Certificates.X509KeyUsageFlags]::DigitalSignature, $true))); \
                  $oids = New-Object System.Security.Cryptography.OidCollection; \
                  [void]$oids.Add((New-Object System.Security.Cryptography.Oid('1.3.6.1.5.5.7.3.3'))); \
                  $req.CertificateExtensions.Add((New-Object System.Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension($oids, $false))); \
                  $now = [DateTimeOffset]::UtcNow; \
                  $cert = $req.CreateSelfSigned($now.AddMinutes(-5), $now.AddYears(3)); \
                  [System.IO.File]::WriteAllBytes($cer, $cert.Export([System.Security.Cryptography.X509Certificates.X509ContentType]::Cert)); \
                  [System.IO.File]::WriteAllBytes($pfxOut, $cert.Export([System.Security.Cryptography.X509Certificates.X509ContentType]::Pfx, $pfxPwd)); \
                  Write-Output $cert.Thumbprint \
                } finally { \
                  if ($null -ne $cert) { $cert.Dispose() }; \
                  if ($null -ne $rsa) { $rsa.Dispose() } \
                }";

            let ps_res = Command::new("powershell")
                .env("TINSLEY_CERT_PUB", publisher)
                .env("TINSLEY_CERT_OUT", &cer_out)
                .env("TINSLEY_CERT_PFX_OUT", &pfx_tmp)
                .env("TINSLEY_CERT_PFX_PWD", &ephemeral_pwd)
                .args(["-NoProfile", "-Command", PS_SCRIPT])
                .output();
            let ps_out = match ps_res {
                Ok(out) => out,
                Err(e) => {
                    let _ = fs::remove_file(&pfx_tmp);
                    return Err(e).context("failed to execute powershell for dev cert generation");
                }
            };
            if !ps_out.status.success() {
                let _ = fs::remove_file(&pfx_tmp);
                bail!(
                    "Self-signed dev certificate creation/export failed (stdout={}, stderr={})",
                    String::from_utf8_lossy(&ps_out.stdout).trim(),
                    String::from_utf8_lossy(&ps_out.stderr).trim()
                );
            }
            let thumbprint = String::from_utf8_lossy(&ps_out.stdout).trim().to_string();
            if thumbprint.len() != 40 || !thumbprint.chars().all(|c| c.is_ascii_hexdigit()) {
                let _ = fs::remove_file(&pfx_tmp);
                bail!(
                    "Self-signed dev certificate returned invalid thumbprint: {thumbprint:?} (stderr={})",
                    String::from_utf8_lossy(&ps_out.stderr).trim()
                );
            }
            if !cer_out.is_file() || !pfx_tmp.is_file() {
                let _ = fs::remove_file(&pfx_tmp);
                bail!(
                    "Self-signed dev certificate output missing (cer_exists={}, pfx_exists={})",
                    cer_out.is_file(),
                    pfx_tmp.is_file()
                );
            }
            println!(
                "Exported dev cert: {} (thumbprint={thumbprint})",
                cer_out.display()
            );
            args.push("/f".into());
            args.push(pfx_tmp.to_string_lossy().into_owned());
            args.push("/p".into());
            args.push(ephemeral_pwd);
        }
        args.push(msix_path.to_string_lossy().into_owned());
        let sign_res = Command::new(&signtool)
            .args(&args)
            .status()
            .context("failed to execute signtool.exe");
        if let Some(ref pfx_tmp) = ephemeral_pfx {
            let _ = fs::remove_file(pfx_tmp);
        }
        let sign_status = sign_res?;
        if !sign_status.success() {
            bail!("signtool.exe sign failed with status {sign_status}");
        }
    }

    let size = fs::metadata(&msix_path)?.len();
    println!("MSIX packaged: {} ({} bytes)", msix_path.display(), size);
    Ok(())
}

fn cmd_package_portable(root: &Path, version: &str) -> Result<()> {
    let deps = load_dependencies(root)?;
    let staging = root.join("target").join("portable-staging");
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(staging.join("runtime").join("qemu"))?;

    let tauri_release = root
        .join("app")
        .join("src-tauri")
        .join("target")
        .join("release");
    let gui_src = [
        tauri_release.join("Tinsley-VM.exe"),
        tauri_release.join("tinsley-vm.exe"),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .with_context(|| {
        format!(
            "Release GUI exe not found in {} (build Tauri release first)",
            tauri_release.display()
        )
    })?;
    fs::copy(&gui_src, staging.join("Tinsley-VM.exe"))?;

    let cli_src = root.join("target").join("release").join("tinsley.exe");
    if !cli_src.is_file() {
        bail!(
            "Release CLI exe not found at {} (run `cargo build --release -p tinsley-cli`)",
            cli_src.display()
        );
    }
    fs::copy(&cli_src, staging.join("tinsley.exe"))?;

    let qemu_src = root.join("runtime").join("qemu");
    if !qemu_src.is_dir() {
        bail!("QEMU runtime not found at {}", qemu_src.display());
    }
    verify_runtime_dir(&qemu_src, &deps.qemu_runtime)
        .context("runtime/qemu SHA-256 verification failed before portable packaging")?;
    copy_dir_recursive(&qemu_src, &staging.join("runtime").join("qemu"))?;

    for file in [
        "images-manifest.json",
        "dependencies.json",
        "README.md",
        "LICENSE",
    ] {
        let src = root.join(file);
        if !src.is_file() {
            bail!(
                "Missing required file for portable bundle: {}",
                src.display()
            );
        }
        fs::copy(&src, staging.join(file))?;
    }

    let launcher = "@echo off\r\nsetlocal\r\nset \"TINSLEY_DATA_DIR=%~dp0data\"\r\nif not exist \"%TINSLEY_DATA_DIR%\" mkdir \"%TINSLEY_DATA_DIR%\"\r\nstart \"\" \"%~dp0Tinsley-VM.exe\" %*\r\n";
    fs::write(staging.join("Launch-Portable-LocalData.cmd"), launcher)?;

    let zip_path = root
        .join("target")
        .join("bundle")
        .join("portable")
        .join(format!("Tinsley-VM_v{version}_x64-portable.zip"));
    zip_dir_recursive(&staging, &zip_path)?;

    let size = fs::metadata(&zip_path)?.len();
    println!(
        "Portable zip packaged: {} ({} bytes)",
        zip_path.display(),
        size
    );
    Ok(())
}

fn cmd_package_qemu_runtime(root: &Path) -> Result<()> {
    let deps = load_dependencies(root)?;
    let qemu_src = root.join("runtime").join("qemu");
    verify_runtime_dir(&qemu_src, &deps.qemu_runtime)
        .context("runtime/qemu SHA-256 verification failed")?;

    let zip_path = root.join("target").join("bundle").join(format!(
        "qemu-windows-amd64-{}.zip",
        deps.qemu_runtime.version
    ));
    zip_dir_recursive(&qemu_src, &zip_path)?;
    let (sha256, size) = sha256_file(&zip_path)?;
    println!(
        "QEMU runtime zip packaged: {} ({} bytes, sha256: {})",
        zip_path.display(),
        size,
        sha256
    );
    Ok(())
}
