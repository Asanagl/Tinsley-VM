use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use ntscvm_core::arch::{
    AgentTransport, CheckStatus, DistroId, ExecRequest, ImageTier, PackageInstallRequest,
    PortForwardRule, Protocol, ResetMode, ToolkitId, VmLifecycle,
};
use ntscvm_core::downloader::{
    ImageManifest, find_images_manifest_for_paths, is_real_hash_for, verify_file_hash,
};
use ntscvm_core::manager::{CreateInstanceRequest, VmManager};

#[derive(Debug, Parser)]
#[command(
    name = "ntscvm",
    version,
    about = "NtscVM-Cage CLI — local Linux computer networking lab VM"
)]
struct Cli {
    /// Emit machine-readable JSON output
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run host environment preflight diagnostics (OS build, disk, WebView2, WHPX, SAC/AV)
    Doctor,
    /// Manage layered Debian 13 base/desktop qcow2 images
    Image {
        #[command(subcommand)]
        action: ImageCommands,
    },
    /// Manage VM instances (create, list, switch, delete)
    Instance {
        #[command(subcommand)]
        action: InstanceCommands,
    },
    /// Manage modular toolkits inside the running VM
    Pkg {
        #[command(subcommand)]
        action: PkgCommands,
    },
    /// Manage VM lifecycle
    Vm {
        #[command(subcommand)]
        action: VmCommands,
    },
    /// Manage dynamic QMP SLIRP port forwarding rules
    Port {
        #[command(subcommand)]
        action: PortCommands,
    },
    /// Open an interactive SSH session into the running VM
    Ssh {
        /// Extra arguments passed to ssh
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Execute a non-interactive command inside the VM via ntscvm-agent
    Exec {
        /// Working directory inside guest
        #[arg(long)]
        cwd: Option<String>,
        /// Command timeout in seconds
        #[arg(long, default_value_t = 30)]
        timeout: u64,
        /// Command string and arguments to execute
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Export a sanitized diagnostic zip bundle (strips tokens & secrets)
    Diag {
        /// Output zip file path
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Classify a recent failure and suggest one-click remediation steps
    Diagnose {
        /// Optional error message to classify alongside serial logs & doctor report
        #[arg(long)]
        error: Option<String>,
    },
    /// Show sanitized trailing lines of VM serial or last provisioning log
    Logs {
        /// Maximum number of lines to print (1..=2000)
        #[arg(long, default_value_t = 120)]
        lines: usize,
    },
    /// Manage safe download cache cleanup (removes only *.part / *.tmp / *.checksum)
    Cache {
        #[command(subcommand)]
        action: CacheCommands,
    },
    /// Detect active local host proxy settings
    Proxy {
        #[command(subcommand)]
        action: ProxyCommands,
    },
}

#[derive(Debug, Subcommand)]
enum CacheCommands {
    /// Remove partial/temp download files while preserving verified images & VM disks
    Clean,
}

#[derive(Debug, Subcommand)]
enum ProxyCommands {
    /// Probe Windows system proxy, environment variables, and common localhost ports
    Detect,
}

#[derive(Debug, Subcommand)]
enum ImageCommands {
    /// Download an image tier using multi-mirror speed probing, Range resume & SHA-256 verification
    Fetch {
        /// Image tier: base or desktop
        #[arg(long, default_value = "base")]
        tier: String,
        /// Optional path to images-manifest.json
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Route image download through localhost proxy
        #[arg(long)]
        use_proxy: bool,
        /// Localhost proxy port (implies --use-proxy)
        #[arg(long)]
        proxy_port: Option<u16>,
    },
    /// Import a local .qcow2 image offline with optional SHA-256 verification
    Import {
        /// Source .qcow2 file path
        path: PathBuf,
        /// Image tier: base or desktop
        #[arg(long, default_value = "base")]
        tier: String,
        /// Optional expected SHA-256 hex digest
        #[arg(long)]
        sha256: Option<String>,
    },
    /// Verify installed images against images-manifest.json
    Verify {
        /// Optional path to images-manifest.json
        #[arg(long)]
        manifest: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum VmCommands {
    /// Start the VM (waits for ntscvm-agent healthz; use --foreground to keep JobObject attached)
    Start {
        /// Stay in foreground with JobObject attached until Ctrl+C
        #[arg(long)]
        foreground: bool,
    },
    /// Gracefully stop the VM via QMP system_powerdown
    Stop,
    /// Show current VM runtime state and live telemetry
    Status,
    /// Reset VM disks (default: system-only preserving /home; --mode system|factory|upgrade-desktop)
    Reset {
        /// Reset mode: system (default), factory, or upgrade-desktop
        #[arg(long)]
        mode: Option<String>,
        /// Wipe both system.qcow2 and home.qcow2
        #[arg(long)]
        factory: bool,
        /// Upgrade system.qcow2 to desktop layer while preserving home.qcow2
        #[arg(long)]
        upgrade_desktop: bool,
    },
}

#[derive(Debug, Subcommand)]
enum PortCommands {
    /// Add a TCP/UDP port forwarding rule (applies live via QMP if VM is running)
    Add {
        #[arg(long, default_value = "tcp")]
        protocol: String,
        #[arg(long, default_value = "127.0.0.1")]
        bind: String,
        #[arg(long)]
        host: u16,
        #[arg(long)]
        guest: u16,
        #[arg(long)]
        name: Option<String>,
        /// Required when binding to 0.0.0.0 (LAN exposure)
        #[arg(long)]
        confirm_lan: bool,
    },
    /// Remove a port forwarding rule by ID
    Rm { id: String },
    /// Enable or disable a port forwarding rule live via QMP
    Toggle {
        id: String,
        #[arg(long, default_missing_value = "true", num_args = 0..=1, default_value_t = false)]
        enabled: bool,
    },
    /// List configured and auto-detected guest ports
    Ls,
}

#[derive(Debug, Subcommand)]
enum InstanceCommands {
    /// List configured VM instances
    Ls,
    /// Create and NoCloud-provision a new distro instance (debian13, ubuntu2404, centos_stream9, fedora42, kali)
    Create {
        #[arg(long)]
        distro: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value = "net_core,packet_sec")]
        toolkits: String,
        #[arg(long)]
        vcpus: Option<u32>,
        #[arg(long)]
        memory_mb: Option<u32>,
        /// Stream live sanitized host/guest/serial provisioning logs to stderr
        #[arg(long)]
        verbose: bool,
        /// Route image download and provisioning through localhost proxy
        #[arg(long)]
        use_proxy: bool,
        /// Localhost proxy port (implies --use-proxy)
        #[arg(long)]
        proxy_port: Option<u16>,
    },
    /// Switch active VM instance
    Use { id: String },
    /// Delete a VM instance and its virtual disks
    Rm { id: String },
}

#[derive(Debug, Subcommand)]
enum PkgCommands {
    /// List modular toolkits and installation status inside the running VM
    Ls,
    /// Install modular toolkits inside the running VM (net_core, packet_sec, web_lab, dev_build, desktop)
    Install {
        #[arg(required = true)]
        toolkits: Vec<String>,
    },
}

fn parse_tier(s: &str) -> Result<ImageTier> {
    match s.to_ascii_lowercase().as_str() {
        "base" => Ok(ImageTier::Base),
        "desktop" => Ok(ImageTier::Desktop),
        other => bail!("unsupported tier `{other}`; expected `base` or `desktop`"),
    }
}

fn parse_protocol(s: &str) -> Result<Protocol> {
    match s.to_ascii_lowercase().as_str() {
        "tcp" => Ok(Protocol::Tcp),
        "udp" => Ok(Protocol::Udp),
        other => bail!("unsupported protocol `{other}`; expected `tcp` or `udp`"),
    }
}

fn parse_distro(s: &str) -> Result<DistroId> {
    match s.to_ascii_lowercase().replace('-', "_").as_str() {
        "debian13" | "debian" => Ok(DistroId::Debian13),
        "ubuntu2404" | "ubuntu" => Ok(DistroId::Ubuntu2404),
        "centos_stream9" | "centos" | "centos9" => Ok(DistroId::CentosStream9),
        "fedora42" | "fedora" => Ok(DistroId::Fedora42),
        "kali" | "kali_linux" => Ok(DistroId::Kali),
        other => bail!(
            "unsupported distro `{other}`; expected debian13, ubuntu2404, centos_stream9, fedora42, or kali"
        ),
    }
}

fn parse_toolkits(csv: &str) -> Result<Vec<ToolkitId>> {
    let mut kits = Vec::new();
    for raw in csv.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let kit = match raw.to_ascii_lowercase().as_str() {
            "net_core" => ToolkitId::NetCore,
            "packet_sec" => ToolkitId::PacketSec,
            "web_lab" => ToolkitId::WebLab,
            "dev_build" => ToolkitId::DevBuild,
            "desktop" => ToolkitId::Desktop,
            other => bail!("unsupported toolkit `{other}`"),
        };
        if !kits.contains(&kit) {
            kits.push(kit);
        }
    }
    Ok(kits)
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let manager = VmManager::discover().context("failed to initialize NtscVM manager")?;

    match cli.command {
        Commands::Doctor => {
            let report = manager.doctor()?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("NtscVM-Cage Host Environment Doctor");
                println!("===================================");
                for c in &report.checks {
                    let badge = match c.status {
                        CheckStatus::Pass => "[PASS]",
                        CheckStatus::Warn => "[WARN]",
                        CheckStatus::Fail => "[FAIL]",
                    };
                    println!("{badge} {} ({}): {}", c.name, c.id, c.message);
                    if let Some(rem) = &c.remediation {
                        println!("       -> Remediation: {rem}");
                    }
                }
                println!("-----------------------------------");
                println!(
                    "Overall: {} | WHPX: {} | Recommended Accel: {:?}",
                    if report.passed { "READY" } else { "BLOCKED" },
                    if report.whpx_available {
                        "available"
                    } else {
                        "unavailable (TCG fallback)"
                    },
                    report.recommended_accel
                );
            }
        }

        Commands::Image { action } => match action {
            ImageCommands::Fetch {
                tier,
                manifest,
                use_proxy,
                proxy_port,
            } => {
                let tier = parse_tier(&tier)?;
                let want_proxy = if use_proxy || proxy_port.is_some() {
                    Some(true)
                } else {
                    None
                };
                let snap = manager
                    .fetch_image_with_proxy(
                        tier,
                        manifest.as_deref(),
                        want_proxy,
                        proxy_port,
                        |p| {
                            if !cli.json {
                                eprintln!(
                                    "[{:?}] {} {}/{} bytes ({} B/s)",
                                    p.phase,
                                    p.mirror_name,
                                    p.downloaded_bytes,
                                    p.total_bytes,
                                    p.speed_bps
                                );
                            }
                        },
                    )
                    .await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&snap)?);
                } else {
                    println!("Image `{tier}` ready in {}", snap.storage_dir);
                }
            }
            ImageCommands::Import { path, tier, sha256 } => {
                let tier = parse_tier(&tier)?;
                let snap = manager.import_image(tier, &path, sha256.as_deref())?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&snap)?);
                } else {
                    println!("Imported `{tier}` image into {}", snap.storage_dir);
                }
            }
            ImageCommands::Verify { manifest } => {
                let paths = manager.effective_paths()?;
                let manifest_path = manifest
                    .or_else(|| find_images_manifest_for_paths(&paths))
                    .context("images-manifest.json not found")?;
                let parsed = ImageManifest::load_from_file(&manifest_path)?;
                let mut results = Vec::new();
                for img in &parsed.images {
                    let local_path = paths.images_dir().join(&img.filename);
                    let sidecar = paths
                        .images_dir()
                        .join(format!("{}.verified.sha256", img.filename));
                    let alg = if img.algorithm.is_empty() {
                        "SHA256"
                    } else {
                        img.algorithm.as_str()
                    };
                    let status = if !local_path.is_file() {
                        "missing".to_string()
                    } else if is_real_hash_for(&img.sha256, alg) {
                        match verify_file_hash(&local_path, &img.sha256, alg) {
                            Ok(_) => format!("ok ({})", local_path.display()),
                            Err(e) => format!("corrupt: {e}"),
                        }
                    } else if let Ok(cached_sha) = std::fs::read_to_string(&sidecar) {
                        let trimmed = cached_sha.trim();
                        if is_real_hash_for(trimmed, "SHA256") {
                            match verify_file_hash(&local_path, trimmed, "SHA256") {
                                Ok(_) => format!("ok sidecar ({})", local_path.display()),
                                Err(e) => format!("corrupt: {e}"),
                            }
                        } else {
                            format!("present (unverified sidecar): {}", local_path.display())
                        }
                    } else {
                        format!("present (dynamic upstream hash): {}", local_path.display())
                    };
                    results.push(serde_json::json!({
                        "id": img.id,
                        "variant": img.variant,
                        "status": status,
                    }));
                }
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&results)?);
                } else {
                    for r in &results {
                        println!("{}: {}", r["id"], r["status"]);
                    }
                }
            }
        },

        Commands::Instance { action } => match action {
            InstanceCommands::Ls => {
                let cfg = manager.load_config()?;
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "active_instance_id": cfg.active_instance_id,
                            "instances": cfg.instances,
                        }))?
                    );
                } else if cfg.instances.is_empty() {
                    println!("No VM instances configured.");
                } else {
                    for inst in &cfg.instances {
                        let marker = if inst.id == cfg.active_instance_id {
                            "*"
                        } else {
                            " "
                        };
                        println!(
                            "{marker} {} | {} | {} | {} vCPU / {} MiB",
                            inst.id,
                            inst.name,
                            inst.distro.display_name(),
                            inst.vcpus,
                            inst.memory_mb
                        );
                    }
                }
            }
            InstanceCommands::Create {
                distro,
                name,
                toolkits,
                vcpus,
                memory_mb,
                verbose,
                use_proxy,
                proxy_port,
            } => {
                let distro = parse_distro(&distro)?;
                let kits = parse_toolkits(&toolkits)?;
                let has_desktop = kits.contains(&ToolkitId::Desktop);
                let resolved_vcpus = vcpus.unwrap_or(if has_desktop { 4 } else { 2 });
                let resolved_mem = memory_mb.unwrap_or(if has_desktop { 3072 } else { 1536 });
                let want_proxy = if use_proxy || proxy_port.is_some() {
                    Some(true)
                } else {
                    None
                };
                let result = manager
                    .create_and_provision_instance_with_logs(
                        CreateInstanceRequest {
                            name: name.unwrap_or_else(|| distro.display_name().to_string()),
                            distro,
                            toolkits: kits,
                            vcpus: resolved_vcpus,
                            memory_mb: resolved_mem,
                            manifest_path: None,
                            use_download_proxy: want_proxy,
                            download_proxy_port: proxy_port,
                        },
                        |p| {
                            if !cli.json {
                                let detail = p.stage_message.unwrap_or_else(|| {
                                    if p.total_bytes > 0 {
                                        format!("{} / {} bytes", p.downloaded_bytes, p.total_bytes)
                                    } else {
                                        String::new()
                                    }
                                });
                                eprintln!("[{:?}] {} {}", p.phase, p.mirror_name, detail);
                            }
                        },
                        |chunk| {
                            if !cli.json && (verbose || chunk.source != "serial") {
                                for line in chunk.lines {
                                    eprintln!("[{}] {}", chunk.source, line);
                                }
                            }
                        },
                    )
                    .await;
                let inst = match result {
                    Ok(inst) => inst,
                    Err(err) => {
                        if !cli.json {
                            let diag = manager.diagnose_failure(&err.to_string());
                            eprintln!("\n[Diagnosis: {}] {}", diag.code, diag.title);
                            eprintln!("  {}", diag.summary);
                            for act in &diag.actions {
                                eprintln!("  - {}", act.label);
                            }
                        }
                        return Err(err.into());
                    }
                };
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&inst)?);
                } else {
                    println!(
                        "Created instance `{}` ({})",
                        inst.id,
                        inst.distro.display_name()
                    );
                }
            }
            InstanceCommands::Use { id } => {
                let cfg = manager.switch_instance(&id).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&cfg)?);
                } else {
                    println!("Switched active instance to `{}`", cfg.active_instance_id);
                }
            }
            InstanceCommands::Rm { id } => {
                let cfg = manager.delete_instance(&id).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&cfg)?);
                } else {
                    println!(
                        "Deleted instance `{id}` (active: `{}`)",
                        cfg.active_instance_id
                    );
                }
            }
        },

        Commands::Pkg { action } => match action {
            PkgCommands::Ls => {
                let client = manager.agent_client()?;
                let cat = client.package_catalog().await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&cat)?);
                } else {
                    println!("Distro: {} ({})", cat.distro, cat.pkg_manager);
                    for kit in &cat.toolkits {
                        println!(
                            "[{}] {} ({})",
                            if kit.installed {
                                "installed"
                            } else {
                                "missing"
                            },
                            kit.id,
                            kit.name
                        );
                    }
                }
            }
            PkgCommands::Install { toolkits } => {
                let parsed_kits: Vec<ToolkitId> = toolkits
                    .iter()
                    .filter_map(|t| match t.as_str() {
                        "net_core" => Some(ToolkitId::NetCore),
                        "packet_sec" => Some(ToolkitId::PacketSec),
                        "web_lab" => Some(ToolkitId::WebLab),
                        "dev_build" => Some(ToolkitId::DevBuild),
                        "desktop" => Some(ToolkitId::Desktop),
                        _ => None,
                    })
                    .collect();
                let client = manager.agent_client()?;
                let resp = client
                    .install_packages(&PackageInstallRequest { toolkits })
                    .await?;
                if resp.exit_code == 0 {
                    let _ = manager.mutate_config(|cfg_mut| {
                        if let Some(active) = cfg_mut.active_instance_mut() {
                            for kit in &parsed_kits {
                                if !active.toolkits.contains(kit) {
                                    active.toolkits.push(*kit);
                                }
                            }
                            if parsed_kits.contains(&ToolkitId::Desktop) {
                                active.tier = ImageTier::Desktop;
                                cfg_mut.tier = ImageTier::Desktop;
                            }
                        }
                        Ok(())
                    });
                }
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&resp)?);
                } else {
                    println!(
                        "Installed: {:?} | Skipped: {:?}",
                        resp.installed, resp.skipped
                    );
                    if resp.exit_code != 0 && !resp.log.trim().is_empty() {
                        eprintln!("{}", resp.log);
                    }
                }
                if resp.exit_code != 0 {
                    bail!("package install exited with code {}", resp.exit_code);
                }
            }
        },

        Commands::Vm { action } => match action {
            VmCommands::Start { foreground } => {
                let rt = if foreground {
                    manager.start().await?
                } else {
                    manager.start_detached().await?
                };
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rt.sanitized())?);
                } else {
                    println!(
                        "VM Running (PID {:?}, accel {:?}, SSH 127.0.0.1:{:?}, Agent 127.0.0.1:{:?})",
                        rt.qemu_pid, rt.accel, rt.ssh_port, rt.agent_port
                    );
                }
                if foreground {
                    tokio::select! {
                        _ = tokio::signal::ctrl_c() => {
                            let _ = manager.stop().await;
                        }
                        _ = async {
                            loop {
                                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                                if let Ok(st) = manager.status().await
                                    && !st.state.is_active()
                                {
                                    break;
                                }
                            }
                        } => {}
                    }
                }
            }
            VmCommands::Stop => {
                let rt = manager.stop().await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rt.sanitized())?);
                } else {
                    println!("VM stopped (state: {})", rt.state);
                }
            }
            VmCommands::Status => {
                let rt = manager.status().await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rt.sanitized())?);
                } else {
                    println!(
                        "Instance: {} ({}) | State: {} | Tier: {} | Accel: {:?} | PID: {:?} | SSH: {:?} | Agent: {:?}",
                        rt.instance_id,
                        rt.distro,
                        rt.state,
                        rt.tier,
                        rt.accel,
                        rt.qemu_pid,
                        rt.ssh_port,
                        rt.agent_port
                    );
                }
            }
            VmCommands::Reset {
                mode,
                factory,
                upgrade_desktop,
            } => {
                let mode = if let Some(m) = mode {
                    match m.to_ascii_lowercase().as_str() {
                        "system" | "system_only" | "system-only" => ResetMode::SystemOnly,
                        "factory" | "all" => ResetMode::Factory,
                        "upgrade_desktop" | "upgrade-desktop" | "desktop" => {
                            ResetMode::UpgradeDesktop
                        }
                        other => bail!(
                            "unsupported reset mode `{other}`; expected `system`, `factory`, or `upgrade-desktop`"
                        ),
                    }
                } else if upgrade_desktop {
                    ResetMode::UpgradeDesktop
                } else if factory {
                    ResetMode::Factory
                } else {
                    ResetMode::SystemOnly
                };
                let rt = manager.reset(mode).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rt.sanitized())?);
                } else {
                    println!("VM reset complete (mode: {mode:?}, state: {})", rt.state);
                }
            }
        },

        Commands::Port { action } => match action {
            PortCommands::Add {
                protocol,
                bind,
                host,
                guest,
                name,
                confirm_lan,
            } => {
                let proto = parse_protocol(&protocol)?;
                let bind_tag = bind.replace('.', "_");
                let id = format!("pf-{}-{bind_tag}-{host}", proto.as_str());
                let rule = PortForwardRule {
                    id: id.clone(),
                    name: name.unwrap_or_else(|| format!("{proto}:{host}->{guest}")),
                    protocol: proto,
                    bind_addr: bind,
                    host_port: host,
                    guest_port: guest,
                    auto_detected: false,
                    enabled: true,
                };
                let rules = manager.add_port_forward(rule, confirm_lan).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rules)?);
                } else {
                    println!("Added port forward `{id}` ({} total rules)", rules.len());
                }
            }
            PortCommands::Rm { id } => {
                let rules = manager.remove_port_forward(&id).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rules)?);
                } else {
                    println!("Removed port forward `{id}` ({} remaining)", rules.len());
                }
            }
            PortCommands::Toggle { id, enabled } => {
                let rules = manager.toggle_port_forward(&id, enabled).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rules)?);
                } else {
                    println!("Toggled port forward `{id}` -> enabled={enabled}");
                }
            }
            PortCommands::Ls => {
                let rules = manager.list_port_forwards()?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&rules)?);
                } else if rules.is_empty() {
                    println!("No custom port forwarding rules configured.");
                } else {
                    for r in &rules {
                        println!(
                            "{} [{}] {} {}:{} -> :{} ({})",
                            r.id,
                            if r.enabled { "on" } else { "off" },
                            r.protocol,
                            r.bind_addr,
                            r.host_port,
                            r.guest_port,
                            r.name
                        );
                    }
                }
            }
        },

        Commands::Ssh { args } => {
            let paths = manager.effective_paths()?;
            let ssh_cfg = paths.ssh_config_file();
            if !ssh_cfg.is_file() {
                bail!(
                    "SSH config not found at {}; start the VM first",
                    ssh_cfg.display()
                );
            }
            let status = Command::new("ssh")
                .arg("-F")
                .arg(&ssh_cfg)
                .arg("ntscvm")
                .args(&args)
                .status()
                .context("failed to launch ssh.exe")?;
            if !status.success() {
                std::process::exit(status.code().unwrap_or(1));
            }
        }

        Commands::Exec {
            cwd,
            timeout,
            command,
        } => {
            let client = manager.agent_client()?;
            let resp = client
                .exec(&ExecRequest {
                    command: command.join(" "),
                    cwd,
                    timeout_sec: Some(timeout),
                })
                .await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&resp)?);
            } else {
                print!("{}", resp.stdout);
                eprint!("{}", resp.stderr);
                if resp.exit_code != 0 {
                    std::process::exit(resp.exit_code);
                }
            }
        }

        Commands::Diag { output } => {
            let dest = output.unwrap_or_else(|| {
                let ts = chrono::Utc::now().format("%Y%m%d-%H%M%S");
                PathBuf::from(format!("ntscvm-diag-{ts}.zip"))
            });
            let written = manager.export_diagnostics(&dest)?;
            if cli.json {
                println!("{}", serde_json::json!({ "bundle_path": written }));
            } else {
                println!("Sanitized diagnostic bundle written to: {written}");
            }
        }

        Commands::Diagnose { error } => {
            let msg = match error {
                Some(e) => e,
                None => manager
                    .read_runtime_state()
                    .ok()
                    .and_then(|rt| rt.error_message)
                    .unwrap_or_default(),
            };
            let diag = manager.diagnose_failure(&msg);
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&diag)?);
            } else {
                println!(
                    "[{}] {} ({})",
                    diag.severity.to_uppercase(),
                    diag.title,
                    diag.code
                );
                println!("{}", diag.summary);
                if !diag.actions.is_empty() {
                    println!("Recommended actions:");
                    for act in &diag.actions {
                        if let Some(cmd) = &act.command {
                            println!("  - {}: {cmd}", act.label);
                        } else {
                            println!("  - {}", act.label);
                        }
                    }
                }
            }
        }

        Commands::Logs { lines } => {
            let entries = manager.tail_instance_serial_log(lines)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&entries)?);
            } else if entries.is_empty() {
                println!("No serial or provisioning logs found.");
            } else {
                for line in entries {
                    println!("{line}");
                }
            }
        }

        Commands::Cache { action } => match action {
            CacheCommands::Clean => {
                let res = manager.clear_download_cache()?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "Removed {} temp/partial file(s), freed {} bytes.",
                        res.removed_files, res.freed_bytes
                    );
                }
            }
        },

        Commands::Proxy { action } => match action {
            ProxyCommands::Detect => {
                let res = manager.detect_host_proxy();
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if let Some(port) = res.detected_port {
                    println!(
                        "Detected host proxy on 127.0.0.1:{port} (source: {})",
                        res.source.as_deref().unwrap_or("unknown")
                    );
                } else {
                    println!("No active local host proxy detected.");
                }
            }
        },
    }

    Ok(())
}
