use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};

use crate::arch::{
    CoreError, CoreResult, DistroId, SLIRP_HOST_GATEWAY_IP, ToolkitId, is_custom_desktop_package,
    normalize_and_validate_packages,
};

/// Embedded `guest/agent` files so NoCloud provisioning has zero external asset dependencies
/// across CLI, Portable, NSIS, and MSIX distributions.
pub const EMBEDDED_AGENT_FILES: &[(&str, &str)] = &[
    (
        "__init__.py",
        include_str!("../../../guest/agent/tinsley_agent/__init__.py"),
    ),
    (
        "__main__.py",
        include_str!("../../../guest/agent/tinsley_agent/__main__.py"),
    ),
    (
        "app.py",
        include_str!("../../../guest/agent/tinsley_agent/app.py"),
    ),
    (
        "apt_mirror.py",
        include_str!("../../../guest/agent/tinsley_agent/apt_mirror.py"),
    ),
    (
        "auth.py",
        include_str!("../../../guest/agent/tinsley_agent/auth.py"),
    ),
    (
        "bootstrap.py",
        include_str!("../../../guest/agent/tinsley_agent/bootstrap.py"),
    ),
    (
        "capture.py",
        include_str!("../../../guest/agent/tinsley_agent/capture.py"),
    ),
    (
        "channel.py",
        include_str!("../../../guest/agent/tinsley_agent/channel.py"),
    ),
    (
        "config.py",
        include_str!("../../../guest/agent/tinsley_agent/config.py"),
    ),
    (
        "desktop.py",
        include_str!("../../../guest/agent/tinsley_agent/desktop.py"),
    ),
    (
        "files.py",
        include_str!("../../../guest/agent/tinsley_agent/files.py"),
    ),
    (
        "metrics.py",
        include_str!("../../../guest/agent/tinsley_agent/metrics.py"),
    ),
    (
        "packages.py",
        include_str!("../../../guest/agent/tinsley_agent/packages.py"),
    ),
    (
        "proxy.py",
        include_str!("../../../guest/agent/tinsley_agent/proxy.py"),
    ),
    (
        "pty_shim.py",
        include_str!("../../../guest/agent/tinsley_agent/pty_shim.py"),
    ),
];

pub const EMBEDDED_AGENT_SERVICE: &str =
    include_str!("../../../guest/agent/systemd/tinsley-agent.service");

/// Revision stamped into `/var/lib/tinsley/agent-rev` so already-provisioned VMs
/// can seamlessly hot-sync updated embedded agent files on boot without re-provisioning.
pub const EMBEDDED_AGENT_REV: &str = "0.3.0-r12";

/// Crafted offline-safe `~/.zshrc` written to `/etc/skel/.zshrc`, `/root/.zshrc`, and user home.
pub const DEFAULT_ZSHRC_CONTENT: &str = r#"# >>> tinsley-vm-zshrc v1
# Crafted interactive Zsh profile for Tinsley-VM (offline-safe, zero Nerd Font required)
[[ -o interactive ]] || return

HISTFILE="${HOME}/.zsh_history"
HISTSIZE=20000
SAVEHIST=20000
setopt APPEND_HISTORY SHARE_HISTORY EXTENDED_HISTORY
setopt HIST_IGNORE_ALL_DUPS HIST_IGNORE_SPACE HIST_REDUCE_BLANKS HIST_VERIFY

setopt AUTO_CD AUTO_PUSHD PUSHD_IGNORE_DUPS PUSHD_SILENT
setopt INTERACTIVE_COMMENTS EXTENDED_GLOB NO_BEEP COMPLETE_IN_WORD ALWAYS_TO_END

mkdir -p "${HOME}/.cache/zsh" 2>/dev/null || true
zmodload zsh/complist
autoload -Uz compinit vcs_info up-line-or-beginning-search down-line-or-beginning-search
compinit -d "${HOME}/.cache/zsh/zcompdump"
zstyle ':completion:*' use-cache on
zstyle ':completion:*' cache-path "${HOME}/.cache/zsh/zcompcache"
zstyle ':completion:*' menu select
zstyle ':completion:*' matcher-list 'm:{a-zA-Z}={A-Za-z}' 'r:|[._-]=* r:|=*' 'l:|=* r:|=*'
zstyle ':completion:*' group-name ''
zstyle ':completion:*:descriptions' format '%F{blue}-- %d --%f'
zstyle ':completion:*:warnings' format '%F{yellow}no matches for: %d%f'
zstyle ':completion:*:sudo:*' command-path /usr/local/sbin /usr/local/bin /usr/sbin /usr/bin /sbin /bin
if command -v dircolors >/dev/null 2>&1; then
  eval "$(dircolors -b 2>/dev/null)" || true
  zstyle ':completion:*' list-colors ${(s.:.)LS_COLORS}
fi

bindkey -e
zle -N up-line-or-beginning-search
zle -N down-line-or-beginning-search
bindkey '^[[A' up-line-or-beginning-search
bindkey '^[[B' down-line-or-beginning-search
bindkey '^[OA' up-line-or-beginning-search
bindkey '^[OB' down-line-or-beginning-search
bindkey '^[[H' beginning-of-line
bindkey '^[[F' end-of-line
bindkey '^[[1~' beginning-of-line
bindkey '^[[4~' end-of-line
bindkey '^[[3~' delete-char
bindkey '^[[1;5C' forward-word
bindkey '^[[1;5D' backward-word
bindkey '^[[Z' reverse-menu-complete

setopt PROMPT_SUBST
zstyle ':vcs_info:*' enable git
zstyle ':vcs_info:git:*' formats ' %F{magenta}%b%f'
precmd() {
  vcs_info
  printf '\033]0;%s@%s: %s\007' "${USER}" "${HOST%%.*}" "${(%):-%~}"
  printf '\033]7;file://%s%s\007' "${HOST}" "${PWD}"
}
PROMPT='%(?..%F{red}[%?]%f )%F{green}%n@%m%f %F{cyan}%~%f${vcs_info_msg_0_} %(!.%F{red}#%f.%F{blue}›%f) '

alias ll='ls -alFh --color=auto'
alias la='ls -AF --color=auto'
alias l='ls -CF --color=auto'
alias grep='grep --color=auto'
alias ip='ip -color=auto'
alias ..='cd ..'
alias ...='cd ../..'
alias ports='ss -tulpn'

[[ -r /etc/profile.d/tinsley-proxy.sh ]] && source /etc/profile.d/tinsley-proxy.sh

for _p in /usr/share/zsh-autosuggestions/zsh-autosuggestions.zsh /usr/share/zsh/plugins/zsh-autosuggestions/zsh-autosuggestions.zsh; do
  if [[ -r "${_p}" ]]; then
    ZSH_AUTOSUGGEST_STRATEGY=(history completion)
    ZSH_AUTOSUGGEST_HIGHLIGHT_STYLE='fg=244'
    source "${_p}"
    break
  fi
done
for _f in /usr/share/doc/fzf/examples/key-bindings.zsh /usr/share/fzf/shell/key-bindings.zsh; do
  [[ -r "${_f}" ]] && source "${_f}" && break
done
for _f in /usr/share/doc/fzf/examples/completion.zsh /usr/share/fzf/shell/completion.zsh; do
  [[ -r "${_f}" ]] && source "${_f}" && break
done
for _s in /usr/share/zsh-syntax-highlighting/zsh-syntax-highlighting.zsh /usr/share/zsh/plugins/zsh-syntax-highlighting/zsh-syntax-highlighting.zsh; do
  if [[ -r "${_s}" ]]; then
    source "${_s}"
    break
  fi
done
unset _p _f _s
"#;

/// Marker file indicating safe v0.3.0 fast-boot trims have been applied inside the guest.
pub const FASTBOOT_TRIM_MARKER: &str = "/var/lib/tinsley/fastboot-v1";

/// Idempotent safe boot-trim shell script applied during provisioning and as a one-shot
/// migration for existing instances. Never disables `nginx` or any user service.
pub const FASTBOOT_TRIM_SCRIPT: &str = r##"set -e
mkdir -p /var/lib/tinsley
for unit in systemd-networkd-wait-online.service NetworkManager-wait-online.service; do
  if systemctl list-unit-files "$unit" >/dev/null 2>&1; then
    systemctl mask "$unit" >/dev/null 2>&1 || true
  fi
done
for unit in grub-common.service e2scrub_reap.service unattended-upgrades.service systemd-pstore.service apt-daily.timer apt-daily-upgrade.timer man-db.timer e2scrub_all.timer; do
  systemctl disable "$unit" >/dev/null 2>&1 || true
done
if [ -f /etc/fstab ] && awk '$1 !~ /^#/ && $2 == "/boot/efi" {found=1} END {exit !found}' /etc/fstab; then
  if [ ! -f /etc/fstab.tinsley.bak ]; then
    cp -p /etc/fstab /etc/fstab.tinsley.bak
  fi
  python3 - <<'PY'
from pathlib import Path
fstab = Path("/etc/fstab")
lines = fstab.read_text(encoding="utf-8").splitlines(keepends=True)
changed = False
out = []
for line in lines:
    stripped = line.strip()
    if not stripped or stripped.startswith("#"):
        out.append(line)
        continue
    parts = stripped.split()
    if len(parts) >= 4 and parts[1] == "/boot/efi":
        opts = [o for o in parts[3].split(",") if o]
        line_changed = False
        for req in ("noauto", "x-systemd.automount"):
            if req not in opts:
                opts.append(req)
                line_changed = True
        while len(parts) < 6:
            parts.append("0")
            line_changed = True
        if parts[4] != "0" or parts[5] != "0":
            parts[4] = "0"
            parts[5] = "0"
            line_changed = True
        if line_changed:
            parts[3] = ",".join(opts)
            out.append("\t".join(parts) + "\n")
            changed = True
        else:
            out.append(line)
    else:
        out.append(line)
if changed:
    import os, stat
    st = os.stat(fstab)
    tmp = Path("/etc/fstab.tinsley.tmp")
    try:
        with open(tmp, "w", encoding="utf-8") as fh:
            fh.write("".join(out))
            fh.flush()
            os.fsync(fh.fileno())
        os.chmod(tmp, stat.S_IMODE(st.st_mode))
        os.chown(tmp, st.st_uid, st.st_gid)
        os.replace(tmp, fstab)
    except Exception:
        try:
            tmp.unlink()
        except OSError:
            pass
        raise
PY
fi
NETD_ON=0
NM_ACTIVE=0
if systemctl is-enabled systemd-networkd.service >/dev/null 2>&1; then
  NETD_ON=1
fi
if systemctl is-active NetworkManager.service >/dev/null 2>&1 || systemctl is-enabled NetworkManager.service >/dev/null 2>&1; then
  NM_ACTIVE=1
fi
if [ "$NETD_ON" -eq 1 ] && [ "$NM_ACTIVE" -eq 0 ] && [ ! -f /etc/systemd/network/05-tinsley.network ]; then
  mkdir -p /etc/systemd/network
  cat <<'EOF' > /etc/systemd/network/05-tinsley.network
[Match]
MACAddress=52:54:00:12:34:56

[Network]
Address=10.0.2.15/24
Gateway=10.0.2.2
DNS=10.0.2.3
EOF
fi
printf '1\n' > /var/lib/tinsley/fastboot-v1
sync
"##;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvisionProgressEvent {
    pub step: u8,
    pub total: u8,
    pub stage: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct NoCloudSeedSpec {
    pub instance_id: String,
    pub hostname: String,
    pub guest_username: String,
    pub root_password: String,
    pub distro: DistroId,
    pub toolkits: Vec<ToolkitId>,
    pub custom_packages: Vec<String>,
    pub ssh_public_keys: Vec<String>,
    pub rdp_password: String,
    pub host_proxy_port: Option<u16>,
}

fn resolve_desktop_bridge_packages(distro: DistroId) -> Vec<String> {
    if distro.pkg_manager() == "dnf" {
        let cjk_font = if distro == DistroId::CentosStream9 {
            "google-noto-sans-cjk-ttc-fonts"
        } else {
            "google-noto-sans-cjk-vf-fonts"
        };
        let mut v = vec![
            "dbus-x11",
            "adwaita-icon-theme",
            "hicolor-icon-theme",
            "librsvg2",
            "xdg-utils",
            "xdg-user-dirs",
            "dejavu-sans-fonts",
            "tigervnc-server",
            "novnc",
            "python3-websockify",
            "xrdp",
            "xorgxrdp",
            cjk_font,
        ];
        if distro == DistroId::CentosStream9 {
            v.push("xorg-x11-server-Xorg");
        }
        v.into_iter().map(String::from).collect()
    } else {
        vec![
            "dbus-x11",
            "x11-xserver-utils",
            "adwaita-icon-theme",
            "hicolor-icon-theme",
            "librsvg2-common",
            "gtk2-engines-pixbuf",
            "xdg-utils",
            "xdg-user-dirs",
            "fonts-dejavu-core",
            "fonts-wqy-microhei",
            "tigervnc-standalone-server",
            "tigervnc-common",
            "tigervnc-tools",
            "novnc",
            "websockify",
            "xrdp",
            "xorgxrdp",
        ]
        .into_iter()
        .map(String::from)
        .collect()
    }
}

/// Resolve distro-specific packages for a list of modular toolkits.
pub fn resolve_toolkit_packages(distro: DistroId, toolkits: &[ToolkitId]) -> Vec<String> {
    let mut out = Vec::new();
    let is_dnf = distro.pkg_manager() == "dnf";

    for kit in toolkits {
        let pkgs: Vec<&str> = match (kit, is_dnf) {
            (ToolkitId::NetCore, false) => vec![
                "iproute2",
                "net-tools",
                "iputils-ping",
                "arping",
                "traceroute",
                "mtr-tiny",
                "ethtool",
                "netcat-openbsd",
                "socat",
                "curl",
                "wget",
                "dnsutils",
                "whois",
                "iperf3",
                "nftables",
                "iptables",
                "conntrack",
                "bridge-utils",
            ],
            (ToolkitId::NetCore, true) => vec![
                "iproute",
                "net-tools",
                "iputils",
                "traceroute",
                "mtr",
                "ethtool",
                "nmap-ncat",
                "socat",
                "wget",
                "bind-utils",
                "whois",
                "iperf3",
                "nftables",
                "iptables-nft",
                "conntrack-tools",
                "bridge-utils",
            ],
            (ToolkitId::PacketSec, false) => {
                let mut v = vec!["tcpdump", "tshark", "nmap", "hping3", "python3-scapy"];
                if distro == DistroId::Kali {
                    v.extend(["masscan", "netdiscover", "sqlmap"]);
                }
                v
            }
            (ToolkitId::PacketSec, true) => {
                vec!["tcpdump", "wireshark-cli", "nmap", "python3-scapy"]
            }
            (ToolkitId::WebLab, false) => {
                vec![
                    "nginx-light",
                    "dnsmasq-base",
                    "lftp",
                    "telnet",
                    "jq",
                    "python3-pip",
                ]
            }
            (ToolkitId::WebLab, true) => {
                vec!["nginx", "dnsmasq", "lftp", "telnet", "jq", "python3-pip"]
            }
            (ToolkitId::DevBuild, false) => vec![
                "git",
                "vim",
                "nano",
                "tmux",
                "build-essential",
                "python3-venv",
                "bash-completion",
            ],
            (ToolkitId::DevBuild, true) => vec![
                "git",
                "vim-enhanced",
                "nano",
                "tmux",
                "gcc",
                "gcc-c++",
                "make",
                "bash-completion",
            ],
            (ToolkitId::Desktop, false) => {
                let ff = distro.firefox_bin();
                let mut v = vec![
                    "xfce4-session",
                    "xfwm4",
                    "xfdesktop4",
                    "xfce4-panel",
                    "xfce4-settings",
                    "xfce4-whiskermenu-plugin",
                    "xfce4-notifyd",
                    "thunar",
                    "xfce4-terminal",
                    "adwaita-icon-theme",
                    "hicolor-icon-theme",
                    "librsvg2-common",
                    "gtk2-engines-pixbuf",
                    "xdg-utils",
                    "xdg-user-dirs",
                    "dbus-x11",
                    "x11-xserver-utils",
                    "tigervnc-standalone-server",
                    "tigervnc-common",
                    "tigervnc-tools",
                    "novnc",
                    "websockify",
                    "xrdp",
                    "xorgxrdp",
                    "wireshark",
                    "wireshark-common",
                    ff,
                    "fonts-dejavu-core",
                    "fonts-wqy-microhei",
                ];
                match distro {
                    DistroId::Debian13 => {
                        v.extend([
                            "desktop-base",
                            "tango-icon-theme",
                            "elementary-xfce-icon-theme",
                            "greybird-gtk-theme",
                        ]);
                    }
                    DistroId::Ubuntu2404 => {
                        v.extend([
                            "ubuntu-wallpapers",
                            "yaru-theme-icon",
                            "yaru-theme-gtk",
                            "tango-icon-theme",
                        ]);
                    }
                    DistroId::Kali => {
                        v.extend(["kali-themes", "kali-themes-common", "papirus-icon-theme"]);
                    }
                    _ => {}
                }
                v
            }
            (ToolkitId::Desktop, true) => {
                let cjk_font = if distro == DistroId::CentosStream9 {
                    "google-noto-sans-cjk-ttc-fonts"
                } else {
                    "google-noto-sans-cjk-vf-fonts"
                };
                let mut v = vec![
                    "xfce4-session",
                    "xfwm4",
                    "xfdesktop",
                    "xfce4-panel",
                    "xfce4-settings",
                    "Thunar",
                    "xfce4-terminal",
                    "adwaita-icon-theme",
                    "hicolor-icon-theme",
                    "librsvg2",
                    "xfce4-artwork",
                    "desktop-backgrounds-compat",
                    "xdg-utils",
                    "xdg-user-dirs",
                    "dbus-x11",
                    "tigervnc-server",
                    "novnc",
                    "python3-websockify",
                    "xrdp",
                    "xorgxrdp",
                    "dejavu-sans-fonts",
                ];
                if distro == DistroId::Fedora42 {
                    v.push("fedora-backgrounds");
                }
                if distro == DistroId::CentosStream9 {
                    v.push("xorg-x11-server-Xorg");
                }
                v.extend(["wireshark", "firefox", cjk_font]);
                v
            }
        };

        for pkg in pkgs {
            let s = pkg.to_string();
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

fn yaml_quote(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|c| !c.is_control() && !matches!(*c, '\u{0085}' | '\u{2028}' | '\u{2029}'))
        .collect();
    serde_json::to_string(&cleaned).unwrap_or_else(|_| "\"\"".to_string())
}

/// Render NoCloud `meta-data` YAML.
pub fn render_nocloud_meta_data(spec: &NoCloudSeedSpec) -> String {
    let inst = yaml_quote(&format!("tinsley-{}", spec.instance_id));
    let host = yaml_quote(&spec.hostname);
    format!("instance-id: {inst}\nlocal-hostname: {host}\n")
}

/// Render NoCloud `user-data` YAML for the target distro.
pub fn render_nocloud_user_data(
    spec: &NoCloudSeedSpec,
    seed_port: u16,
    seed_token: &str,
) -> String {
    let token_seg = seed_token.trim_matches('/');
    let seed_base = if token_seg.is_empty() {
        format!("http://{SLIRP_HOST_GATEWAY_IP}:{seed_port}")
    } else {
        format!("http://{SLIRP_HOST_GATEWAY_IP}:{seed_port}/{token_seg}")
    };
    let sudo_group = spec.distro.sudo_group();
    let extra_groups = format!("[{sudo_group}]");
    let firefox_cmd = spec.distro.firefox_bin();

    let mut ssh_block = String::new();
    if !spec.ssh_public_keys.is_empty() {
        ssh_block.push_str("    ssh_authorized_keys:\n");
        for key in &spec.ssh_public_keys {
            let trimmed = key.trim();
            if !trimmed.is_empty() {
                ssh_block.push_str(&format!("      - {}\n", yaml_quote(trimmed)));
            }
        }
    }

    format!(
        r#"#cloud-config
hostname: {hostname}
manage_etc_hosts: true

users:
  - name: {guest_user}
    gecos: Tinsley-VM Lab User
    shell: /bin/bash
    groups: {extra_groups}
    sudo: ALL=(ALL) NOPASSWD:ALL
    lock_passwd: false
    plain_text_passwd: {rdp_pw}
{ssh_block}
ssh_pwauth: false

write_files:
  - path: /etc/modules-load.d/tinsley-fwcfg.conf
    permissions: '0644'
    content: |
      qemu_fw_cfg

  - path: /etc/skel/Desktop/wireshark.desktop
    permissions: '0755'
    content: |
      [Desktop Entry]
      Version=1.0
      Type=Application
      Name=Wireshark
      Comment=Network Protocol Analyzer
      Exec=wireshark
      Icon=wireshark
      Terminal=false
      Categories=Network;System;

  - path: /etc/skel/Desktop/firefox.desktop
    permissions: '0755'
    content: |
      [Desktop Entry]
      Version=1.0
      Type=Application
      Name=Firefox
      Comment=Web Browser
      Exec={firefox_cmd}
      Icon=firefox
      Terminal=false
      Categories=Network;WebBrowser;

  - path: /etc/skel/Desktop/xfce4-terminal.desktop
    permissions: '0755'
    content: |
      [Desktop Entry]
      Version=1.0
      Type=Application
      Name=Terminal
      Comment=XFCE Terminal
      Exec=xfce4-terminal
      Icon=utilities-terminal
      Terminal=false
      Categories=System;TerminalEmulator;

  - path: /etc/skel/.vnc/xstartup
    permissions: '0755'
    content: |
      #!/bin/sh
      unset SESSION_MANAGER
      unset DBUS_SESSION_BUS_ADDRESS
      if command -v dbus-launch >/dev/null 2>&1; then
        exec dbus-launch --exit-with-session startxfce4
      fi
      exec startxfce4

  - path: /etc/skel/.xsession
    permissions: '0755'
    content: |
      #!/bin/sh
      unset SESSION_MANAGER
      unset DBUS_SESSION_BUS_ADDRESS
      exec startxfce4

  - path: /etc/skel/.Xclients
    permissions: '0755'
    content: |
      #!/bin/sh
      unset SESSION_MANAGER
      unset DBUS_SESSION_BUS_ADDRESS
      exec startxfce4

  - path: /etc/sysctl.d/99-tinsley-net.conf
    permissions: '0644'
    content: |
      net.ipv4.ip_forward = 1

  - path: /etc/sudoers.d/tinsley-proxy-env
    permissions: '0440'
    content: |
      Defaults env_keep += "http_proxy https_proxy HTTP_PROXY HTTPS_PROXY no_proxy NO_PROXY"

  - path: /etc/skel/.zshrc
    permissions: '0644'
    content: |
{indented_zshrc}

runcmd:
  - modprobe qemu_fw_cfg || true
  - python3 -c "import urllib.request; opener = urllib.request.build_opener(urllib.request.ProxyHandler({{}})); data = opener.open('{seed_base}/provision.sh', timeout=30).read(); open('/tmp/tinsley-provision.sh', 'wb').write(data)"
  - chmod +x /tmp/tinsley-provision.sh
  - /bin/bash /tmp/tinsley-provision.sh

power_state:
  mode: poweroff
  message: "Tinsley-VM cloud provisioning complete"
  timeout: 30
  condition: true
"#,
        hostname = yaml_quote(&spec.hostname),
        guest_user = yaml_quote(if spec.guest_username.trim().is_empty() {
            "tinsley"
        } else {
            spec.guest_username.trim()
        }),
        extra_groups = extra_groups,
        rdp_pw = yaml_quote(&spec.rdp_password),
        ssh_block = ssh_block,
        firefox_cmd = firefox_cmd,
        seed_base = seed_base,
        indented_zshrc = DEFAULT_ZSHRC_CONTENT
            .lines()
            .map(|l| format!("      {l}"))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// Render the multi-distro `/provision.sh` executed during first-boot NoCloud setup.
pub fn render_provision_script(spec: &NoCloudSeedSpec, seed_port: u16, seed_token: &str) -> String {
    let token_seg = seed_token.trim_matches('/');
    let seed_base = if token_seg.is_empty() {
        format!("http://{SLIRP_HOST_GATEWAY_IP}:{seed_port}")
    } else {
        format!("http://{SLIRP_HOST_GATEWAY_IP}:{seed_port}/{token_seg}")
    };
    let distro = spec.distro;
    let non_desktop_kits: Vec<ToolkitId> = spec
        .toolkits
        .iter()
        .copied()
        .filter(|k| *k != ToolkitId::Desktop)
        .collect();
    let mut core_pkgs = resolve_toolkit_packages(distro, &non_desktop_kits);
    let safe_custom = normalize_and_validate_packages(&spec.custom_packages).unwrap_or_default();
    for pkg in &safe_custom {
        if !core_pkgs.contains(pkg) {
            core_pkgs.push(pkg.clone());
        }
    }
    let core_pkgs_space = core_pkgs.join(" ");
    let has_custom_de = safe_custom.iter().any(|p| is_custom_desktop_package(p));
    let has_explicit_desktop = spec.toolkits.contains(&ToolkitId::Desktop);
    let has_desktop = has_explicit_desktop || has_custom_de;
    let desktop_pkgs_space = if has_explicit_desktop {
        resolve_toolkit_packages(distro, &[ToolkitId::Desktop]).join(" ")
    } else if has_custom_de {
        resolve_desktop_bridge_packages(distro).join(" ")
    } else {
        String::new()
    };
    let has_wireshark_perms = has_desktop
        || spec.toolkits.contains(&ToolkitId::PacketSec)
        || safe_custom
            .iter()
            .any(|p| matches!(p.as_str(), "wireshark" | "tshark" | "wireshark-cli"));
    let proxy_block = if let Some(port) = spec.host_proxy_port {
        format!(
            r#"export http_proxy="http://{SLIRP_HOST_GATEWAY_IP}:{port}"
export https_proxy="http://{SLIRP_HOST_GATEWAY_IP}:{port}"
export HTTP_PROXY="http://{SLIRP_HOST_GATEWAY_IP}:{port}"
export HTTPS_PROXY="http://{SLIRP_HOST_GATEWAY_IP}:{port}"
export no_proxy="localhost,127.0.0.1,{SLIRP_HOST_GATEWAY_IP}"
export NO_PROXY="localhost,127.0.0.1,{SLIRP_HOST_GATEWAY_IP}"
"#
        )
    } else {
        String::new()
    };

    let mirror_setup = match distro {
        DistroId::Debian13 => {
            r#"BEST_MIRROR=$(probe_fastest_mirror "https://mirrors.ustc.edu.cn/debian" "/dists/trixie/main/binary-amd64/Packages.xz" \
  "https://mirrors.ustc.edu.cn/debian" "https://mirrors.tuna.tsinghua.edu.cn/debian" "https://mirrors.cloud.tencent.com/debian" "https://mirrors.aliyun.com/debian" "https://deb.debian.org/debian")
if echo "$BEST_MIRROR" | grep -q "deb.debian.org"; then SEC_MIRROR="https://deb.debian.org/debian-security"; else SEC_MIRROR="${BEST_MIRROR}-security"; fi
cat <<EOF > /etc/apt/sources.list.d/debian.sources
Types: deb
URIs: ${BEST_MIRROR}
Suites: trixie trixie-updates
Components: main contrib non-free non-free-firmware
Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg

Types: deb
URIs: ${SEC_MIRROR}
Suites: trixie-security
Components: main contrib non-free non-free-firmware
Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg
EOF
rm -f /etc/apt/sources.list
"#
        }
        DistroId::Ubuntu2404 => {
            r#"BEST_MIRROR=$(probe_fastest_mirror "https://mirrors.ustc.edu.cn/ubuntu" "/dists/noble/main/binary-amd64/Packages.xz" \
  "https://mirrors.ustc.edu.cn/ubuntu" "https://mirrors.tuna.tsinghua.edu.cn/ubuntu" "https://mirrors.cloud.tencent.com/ubuntu" "https://mirrors.aliyun.com/ubuntu" "http://archive.ubuntu.com/ubuntu")
cat <<EOF > /etc/apt/sources.list.d/ubuntu.sources
Types: deb
URIs: ${BEST_MIRROR}
Suites: noble noble-updates noble-backports
Components: main restricted universe multiverse
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg

Types: deb
URIs: ${BEST_MIRROR}
Suites: noble-security
Components: main restricted universe multiverse
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg
EOF
rm -f /etc/apt/sources.list
"#
        }
        DistroId::Kali => {
            r#"BEST_MIRROR=$(probe_fastest_mirror "https://mirrors.ustc.edu.cn/kali" "/dists/kali-rolling/main/binary-amd64/Packages.gz" \
  "https://mirrors.ustc.edu.cn/kali" "https://mirrors.tuna.tsinghua.edu.cn/kali" "https://mirrors.aliyun.com/kali" "http://http.kali.org/kali")
if [ -f /usr/share/keyrings/kali-archive-keyring.gpg ]; then
  cat <<EOF > /etc/apt/sources.list.d/kali.sources
Types: deb
URIs: ${BEST_MIRROR}
Suites: kali-rolling
Components: main contrib non-free non-free-firmware
Signed-By: /usr/share/keyrings/kali-archive-keyring.gpg
EOF
  rm -f /etc/apt/sources.list
else
  echo "deb ${BEST_MIRROR} kali-rolling main contrib non-free non-free-firmware" > /etc/apt/sources.list
  rm -f /etc/apt/sources.list.d/kali.sources
fi
"#
        }
        DistroId::CentosStream9 => {
            r##"BEST_MIRROR=$(probe_fastest_mirror "https://mirrors.ustc.edu.cn/centos-stream" "/9-stream/BaseOS/x86_64/os/images/pxeboot/vmlinuz" \
  "https://mirrors.ustc.edu.cn/centos-stream" "https://mirrors.tuna.tsinghua.edu.cn/centos-stream" "https://mirrors.aliyun.com/centos-stream" "https://mirror.stream.centos.org")
if [ "$BEST_MIRROR" != "https://mirror.stream.centos.org" ]; then
  python3 - "$BEST_MIRROR" <<'PY'
import glob, re, sys
mirror = sys.argv[1].rstrip("/")
repo_paths = {
    "baseos": "BaseOS",
    "baseos-debuginfo": "BaseOS",
    "baseos-source": "BaseOS",
    "appstream": "AppStream",
    "appstream-debuginfo": "AppStream",
    "appstream-source": "AppStream",
    "crb": "CRB",
    "crb-debuginfo": "CRB",
    "crb-source": "CRB",
    "highavailability": "HighAvailability",
    "nfv": "NFV",
    "rt": "RT",
    "resilientstorage": "ResilientStorage",
    "extras-common": "../SIGs/$stream/extras/$basearch/extras-common",
}
for p in sorted(glob.glob("/etc/yum.repos.d/centos*.repo")):
    out = []
    sec = None
    saw_base = False
    for raw in open(p, "r", encoding="utf-8", errors="replace"):
        s = raw.strip()
        if s.startswith("[") and s.endswith("]"):
            if sec and not saw_base and sec.lower() in repo_paths:
                rp = repo_paths[sec.lower()]
                url = f"{mirror}/$stream/{rp}/$basearch/os/" if not rp.startswith("..") else f"{mirror}/{rp}/"
                out.append(f"baseurl={url}\n")
            sec = s[1:-1]
            saw_base = False
            out.append(raw)
        elif re.match(r"^metalink\s*=", s) and sec and sec.lower() in repo_paths:
            out.append("#" + raw)
        elif re.match(r"^#?baseurl\s*=", s) and sec and sec.lower() in repo_paths:
            rp = repo_paths[sec.lower()]
            url = f"{mirror}/$stream/{rp}/$basearch/os/" if not rp.startswith("..") else f"{mirror}/{rp}/"
            out.append(f"baseurl={url}\n")
            saw_base = True
        else:
            out.append(raw)
    if sec and not saw_base and sec.lower() in repo_paths:
        rp = repo_paths[sec.lower()]
        url = f"{mirror}/$stream/{rp}/$basearch/os/" if not rp.startswith("..") else f"{mirror}/{rp}/"
        out.append(f"baseurl={url}\n")
    with open(p, "w", encoding="utf-8") as fh:
        fh.writelines(out)
PY
fi
dnf install -y dnf-plugins-core || true
dnf config-manager --set-enabled crb || true
dnf install -y epel-release || true
"##
        }
        DistroId::Fedora42 => {
            r##"BEST_MIRROR=$(probe_fastest_mirror "" "/releases/42/Everything/x86_64/os/repodata/repomd.xml" \
  "https://mirrors.aliyun.com/fedora" "https://archives.fedoraproject.org/pub/archive/fedora/linux")
if [ -n "$BEST_MIRROR" ]; then
  python3 - "$BEST_MIRROR" <<'PY'
import os, re, sys
mirror = sys.argv[1].rstrip("/")
for name in ("fedora.repo", "fedora-updates.repo"):
    p = os.path.join("/etc/yum.repos.d", name)
    if not os.path.isfile(p):
        continue
    lines = open(p, "r", encoding="utf-8", errors="replace").readlines()
    sections, cur = [], []
    for ln in lines:
        if ln.strip().startswith("[") and cur:
            sections.append(cur)
            cur = [ln]
        else:
            cur.append(ln)
    if cur:
        sections.append(cur)
    out = []
    for sec in sections:
        has_example = any("download.example/pub/fedora/linux" in l for l in sec)
        for l in sec:
            if has_example and re.match(r"^\s*metalink\s*=", l):
                out.append("#" + l)
            elif has_example and "http://download.example/pub/fedora/linux" in l:
                nl = re.sub(r"^\s*#?baseurl\s*=\s*http://download\.example/pub/fedora/linux", f"baseurl={mirror}", l)
                out.append(nl)
            else:
                out.append(l)
    with open(p, "w", encoding="utf-8") as fh:
        fh.writelines(out)
PY
fi
"##
        }
    };

    let mut agent_downloads = String::new();
    for (name, _) in EMBEDDED_AGENT_FILES {
        agent_downloads.push_str(&format!(
            "curl --noproxy '*' -fsSL \"{seed_base}/agent/{name}\" -o \"/opt/tinsley-agent/tinsley_agent/{name}\"\n"
        ));
    }

    let pkg_install_block = if distro.pkg_manager() == "apt" {
        format!(
            r#"export DEBIAN_FRONTEND=noninteractive
export MAN_DISABLE_DB=1
cat <<'EOF' > /etc/apt/apt.conf.d/99tinsley-fast
Acquire::ForceIPv4 "true";
Acquire::Languages "none";
Acquire::http::Pipeline-Depth "5";
Acquire::Retries "3";
Acquire::http::Timeout "20";
Acquire::https::Timeout "20";
EOF
APT_PROV_OPTS=(-y --no-install-recommends -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold -o Dpkg::Options::=--force-unsafe-io)
echo "wireshark-common wireshark-common/install-setuid boolean true" | debconf-set-selections || true
apt-get update
apt-get install "${{APT_PROV_OPTS[@]}}" python3 python3-aiohttp openssh-server curl ca-certificates cloud-guest-utils e2fsprogs parted zsh
if [ ! -d /sys/firmware/qemu_fw_cfg ] && ! modprobe qemu_fw_cfg 2>/dev/null; then
  KREL=$(uname -r)
  apt-get install "${{APT_PROV_OPTS[@]}}" "linux-modules-extra-${{KREL}}" || \
    apt-get install "${{APT_PROV_OPTS[@]}}" linux-image-generic || true
  depmod -a || true
  modprobe qemu_fw_cfg || true
fi
for P in zsh-autosuggestions zsh-syntax-highlighting fzf; do
  apt-get install "${{APT_PROV_OPTS[@]}}" "$P" || true
done
if ! python3 -c "import aiohttp" 2>/dev/null; then
  apt-get install "${{APT_PROV_OPTS[@]}}" python3-pip
  pip3 install --break-system-packages aiohttp
fi
python3 -c "import aiohttp"
if [ -n "{core_pkgs_space}" ]; then
  report_progress 3 6 "toolkits" "Installing networking & security toolkits"
  apt-get install "${{APT_PROV_OPTS[@]}}" -- {core_pkgs_space} || {{
    for P in {core_pkgs_space}; do
      apt-get install "${{APT_PROV_OPTS[@]}}" -- "$P" || true
    done
  }}
fi
if [ -n "{desktop_pkgs_space}" ]; then
  report_progress 4 6 "desktop" "Installing desktop environment, themes, VNC, RDP & Wireshark"
  apt-get install "${{APT_PROV_OPTS[@]}}" -- {desktop_pkgs_space} || {{
    for P in {desktop_pkgs_space}; do
      apt-get install "${{APT_PROV_OPTS[@]}}" -- "$P" || true
    done
  }}
fi
apt-get clean
rm -rf /var/lib/apt/lists/*
"#
        )
    } else {
        format!(
            r#"grep -q '^ip_resolve=' /etc/dnf/dnf.conf 2>/dev/null || echo 'ip_resolve=4' >> /etc/dnf/dnf.conf
grep -q '^max_parallel_downloads=' /etc/dnf/dnf.conf 2>/dev/null || echo 'max_parallel_downloads=6' >> /etc/dnf/dnf.conf
grep -q '^timeout=' /etc/dnf/dnf.conf 2>/dev/null || echo 'timeout=20' >> /etc/dnf/dnf.conf
grep -q '^retries=' /etc/dnf/dnf.conf 2>/dev/null || echo 'retries=3' >> /etc/dnf/dnf.conf
dnf makecache
dnf install -y --allowerasing python3 python3-pip openssh-server ca-certificates cloud-utils-growpart e2fsprogs xfsprogs parted zsh
if [ ! -d /sys/firmware/qemu_fw_cfg ] && ! modprobe qemu_fw_cfg 2>/dev/null; then
  KREL=$(uname -r)
  dnf install -y "kernel-modules-${{KREL}}" || dnf install -y kernel-modules || true
  depmod -a || true
  modprobe qemu_fw_cfg || true
fi
for P in zsh-autosuggestions zsh-syntax-highlighting fzf; do
  dnf install -y --allowerasing "$P" || true
done
dnf install -y --allowerasing python3-aiohttp || pip3 install aiohttp
python3 -c "import aiohttp"
systemctl enable sshd
if [ -n "{core_pkgs_space}" ]; then
  report_progress 3 6 "toolkits" "Installing networking & security toolkits"
  dnf install -y --allowerasing --skip-broken -- {core_pkgs_space} || {{
    for P in {core_pkgs_space}; do
      dnf install -y --allowerasing -- "$P" || true
    done
  }}
fi
if [ -n "{desktop_pkgs_space}" ]; then
  report_progress 4 6 "desktop" "Installing desktop environment, themes, VNC, RDP & Wireshark"
  dnf install -y --allowerasing --skip-broken -- {desktop_pkgs_space} || {{
    for P in {desktop_pkgs_space}; do
      dnf install -y --allowerasing -- "$P" || true
    done
  }}
fi
dnf clean all
"#
        )
    };

    let guest_user = if spec.guest_username.trim().is_empty() {
        "tinsley"
    } else {
        spec.guest_username.trim()
    };
    let guest_user_sh = sh_quote(guest_user);
    let root_pw_block = if spec.root_password.is_empty() {
        String::new()
    } else {
        format!(
            "if command -v chpasswd >/dev/null 2>&1; then\n  printf 'root:%s\\n' {} | chpasswd\nfi\n",
            sh_quote(&spec.root_password)
        )
    };

    let wireshark_perm_block = if has_wireshark_perms {
        r#"groupadd -f wireshark || true
usermod -aG wireshark "$TINSLEY_USER" || true
if [ -x /usr/bin/dumpcap ]; then
  chgrp wireshark /usr/bin/dumpcap || true
  chmod 750 /usr/bin/dumpcap || true
  setcap cap_net_raw,cap_net_admin=eip /usr/bin/dumpcap || true
fi
"#
    } else {
        ""
    };

    let desktop_finalize = if has_desktop {
        r#"systemctl disable xrdp || true
systemctl disable xrdp-sesman || true
mkdir -p "/home/${TINSLEY_USER}/Desktop"
cp -f /etc/skel/Desktop/*.desktop "/home/${TINSLEY_USER}/Desktop/" || true
chmod 0755 "/home/${TINSLEY_USER}/Desktop/"*.desktop 2>/dev/null || true
if command -v gdk-pixbuf-query-loaders >/dev/null 2>&1; then
  gdk-pixbuf-query-loaders --update-cache >/dev/null 2>&1 || true
fi
for LQ in /usr/lib/*/gdk-pixbuf-2.0/gdk-pixbuf-query-loaders; do
  if [ -x "$LQ" ]; then
    "$LQ" --update-cache >/dev/null 2>&1 || true
  fi
done
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  for DIR in /usr/share/icons/*; do
    if [ -f "$DIR/index.theme" ]; then
      gtk-update-icon-cache -f -t "$DIR" >/dev/null 2>&1 || true
    fi
  done
fi
if command -v xdg-user-dirs-update >/dev/null 2>&1; then
  su -s /bin/sh "$TINSLEY_USER" -c 'xdg-user-dirs-update' >/dev/null 2>&1 || true
fi
"#
    } else {
        ""
    };

    format!(
        r#"#!/usr/bin/env bash
set -euo pipefail

TINSLEY_USER={guest_user_sh}
SEED_BASE="{seed_base}"
report_progress() {{
  local step="$1"
  local total="$2"
  local stage="$3"
  local msg="$4"
  local payload
  payload=$(python3 -c 'import json,sys; print(json.dumps({{"step":int(sys.argv[1]),"total":int(sys.argv[2]),"stage":sys.argv[3],"message":sys.argv[4]}}))' "$step" "$total" "$stage" "$msg" 2>/dev/null || printf '{{"step":%s,"total":%s,"stage":"%s","message":"%s"}}' "$step" "$total" "$stage" "$msg")
  curl --noproxy '*' -fsS -X POST "${{SEED_BASE}}/progress" -H "Content-Type: application/json" \
    -d "$payload" >/dev/null 2>&1 || true
}}

probe_fastest_mirror() {{
  local fallback="$1"
  local probe_path="$2"
  shift 2
  local tmpdir
  tmpdir=$(mktemp -d)
  local idx=0
  for M in "$@"; do
    idx=$((idx + 1))
    (
      TARGET_URL="${{M}}${{probe_path}}"
      if [[ "$probe_path" == */repodata/repomd.xml ]]; then
        XML=$(curl -4 -fsS --connect-timeout 3 --max-time 5 "$TARGET_URL" 2>/dev/null || true)
        REL=$(printf '%s' "$XML" | grep -oE 'href="repodata/[^"]+primary\.xml\.(zst|gz|xz)"' | head -n 1 | sed 's/href="//;s/"$//')
        if [ -n "$REL" ]; then
          REPO_BASE="${{TARGET_URL%/repodata/repomd.xml}}"
          TARGET_URL="${{REPO_BASE}}/${{REL}}"
        fi
      fi
      STATS=$(curl -4 -fsS -r 0-2097151 -o /dev/null -w '%{{speed_download}} %{{size_download}}' --connect-timeout 3 --max-time 6 "$TARGET_URL" 2>/dev/null || true)
      SPD=$(printf '%s' "$STATS" | awk '{{printf "%d", $1}}')
      SZ=$(printf '%s' "$STATS" | awk '{{printf "%d", $2}}')
      if [ -n "$SPD" ] && [ "$SPD" -gt 0 ] && [ -n "$SZ" ] && [ "$SZ" -ge 65536 ]; then
        printf '%d %s\n' "$SPD" "$M" > "${{tmpdir}}/${{idx}}"
      fi
    ) &
  done
  wait
  local top_line
  top_line=$(cat "${{tmpdir}}"/* 2>/dev/null | sort -rn | head -n 1)
  rm -rf "$tmpdir"
  if [ -n "$top_line" ]; then
    local best_spd best_url
    best_spd=$(printf '%s' "$top_line" | awk '{{print $1}}')
    best_url=$(printf '%s' "$top_line" | awk '{{print $2}}')
    printf '%d' "$((best_spd / 1024))" > /tmp/tinsley-mirror-kbps
    printf '%s' "$best_url"
  else
    printf '0' > /tmp/tinsley-mirror-kbps
    printf '%s' "$fallback"
  fi
}}

{proxy_block}
report_progress 1 6 "mirror" "Benchmarking mirror download throughput"
{mirror_setup}
MIRROR_KBPS=$(cat /tmp/tinsley-mirror-kbps 2>/dev/null || echo 0)
if [ -n "${{BEST_MIRROR:-}}" ] && [ "$MIRROR_KBPS" -gt 0 ]; then
  report_progress 1 6 "mirror" "Selected ${{BEST_MIRROR}} (${{MIRROR_KBPS}} KB/s)"
fi

report_progress 2 6 "base" "Installing runtime prerequisites"
{pkg_install_block}

report_progress 5 6 "agent" "Installing tinsley-agent control plane"
mkdir -p /opt/tinsley-agent/tinsley_agent /var/lib/tinsley "/home/${{TINSLEY_USER}}/captures"
{agent_downloads}
curl --noproxy '*' -fsSL "${{SEED_BASE}}/tinsley-agent.service" -o /etc/systemd/system/tinsley-agent.service
test -s /opt/tinsley-agent/tinsley_agent/__main__.py
systemctl daemon-reload
systemctl enable tinsley-agent.service

{root_pw_block}{wireshark_perm_block}
{desktop_finalize}
if [ -f /etc/skel/.zshrc ]; then
  [ -f "/home/${{TINSLEY_USER}}/.zshrc" ] || cp -f /etc/skel/.zshrc "/home/${{TINSLEY_USER}}/.zshrc"
  [ -f /root/.zshrc ] || cp -f /etc/skel/.zshrc /root/.zshrc
fi
mkdir -p "/home/${{TINSLEY_USER}}/.cache/zsh" /root/.cache/zsh || true
ZSH_BIN=$(command -v zsh || true)
if [ -n "$ZSH_BIN" ]; then
  usermod -s "$ZSH_BIN" "$TINSLEY_USER" || true
  usermod -s "$ZSH_BIN" root || true
fi
chown -R "${{TINSLEY_USER}}:${{TINSLEY_USER}}" "/home/${{TINSLEY_USER}}" || true
if command -v restorecon >/dev/null 2>&1; then
  restorecon -RF /etc/systemd/system/tinsley-agent.service /opt/tinsley-agent /var/lib/tinsley "/home/${{TINSLEY_USER}}" || true
fi

report_progress 6 6 "finalize" "Configuring fast fw_cfg boot"
rm -f /etc/cloud/cloud-init.disabled
for unit in cloud-init-local cloud-init cloud-init-main cloud-init-network cloud-config cloud-final cloud-init-hotplugd; do
  mkdir -p "/etc/systemd/system/${{unit}}.service.d"
  cat <<'EOF' > "/etc/systemd/system/${{unit}}.service.d/tinsley.conf"
[Unit]
ConditionPathExists=!/sys/firmware/qemu_fw_cfg/by_name/opt/tinsley/runtime/raw
EOF
done
{fastboot_trim_block}
if [ -d /etc/default/grub.d ] || [ -f /etc/default/grub ]; then
  mkdir -p /etc/default/grub.d
  cat <<'EOF' > /etc/default/grub.d/99-tinsley-fastboot.cfg
GRUB_TIMEOUT=0
GRUB_RECORDFAIL_TIMEOUT=0
GRUB_TIMEOUT_STYLE=hidden
EOF
  if command -v update-grub >/dev/null 2>&1; then
    update-grub >/dev/null 2>&1 || true
  elif command -v grub2-mkconfig >/dev/null 2>&1 && [ -f /boot/grub2/grub.cfg ]; then
    grub2-mkconfig -o /boot/grub2/grub.cfg >/dev/null 2>&1 || true
  fi
fi
systemctl daemon-reload || true
echo '{{"distro":"{distro}"}}' > /var/lib/tinsley/provisioned.json
printf '%s\n' '{agent_rev}' > /var/lib/tinsley/agent-rev
rm -f /tmp/tinsley-provision.sh
sync
report_progress 6 6 "done" "Provisioning complete"
"#,
        guest_user_sh = guest_user_sh,
        seed_base = seed_base,
        proxy_block = proxy_block,
        mirror_setup = mirror_setup,
        pkg_install_block = pkg_install_block,
        agent_downloads = agent_downloads,
        root_pw_block = root_pw_block,
        wireshark_perm_block = wireshark_perm_block,
        desktop_finalize = desktop_finalize,
        fastboot_trim_block = FASTBOOT_TRIM_SCRIPT,
        distro = distro.as_str(),
        agent_rev = EMBEDDED_AGENT_REV,
    )
}

/// Spawn an ephemeral localhost HTTP server for NoCloud provisioning (`127.0.0.1:<port>/<token>/...`).
pub async fn spawn_nocloud_seed_server(
    spec: NoCloudSeedSpec,
) -> CoreResult<(
    u16,
    String,
    mpsc::UnboundedReceiver<ProvisionProgressEvent>,
    oneshot::Sender<()>,
)> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| CoreError::Other(format!("failed to bind NoCloud seed server: {e}")))?;
    let port = listener.local_addr()?.port();
    let seed_token = uuid::Uuid::new_v4().simple().to_string();
    let prefix = format!("/{seed_token}");

    let mut routes: HashMap<String, Vec<u8>> = HashMap::new();
    routes.insert(
        format!("{prefix}/user-data"),
        render_nocloud_user_data(&spec, port, &seed_token).into_bytes(),
    );
    routes.insert(
        format!("{prefix}/meta-data"),
        render_nocloud_meta_data(&spec).into_bytes(),
    );
    routes.insert(format!("{prefix}/vendor-data"), Vec::new());
    routes.insert(format!("{prefix}/network-config"), Vec::new());
    routes.insert(
        format!("{prefix}/provision.sh"),
        render_provision_script(&spec, port, &seed_token).into_bytes(),
    );
    routes.insert(
        format!("{prefix}/tinsley-agent.service"),
        EMBEDDED_AGENT_SERVICE.as_bytes().to_vec(),
    );
    for (name, content) in EMBEDDED_AGENT_FILES {
        routes.insert(
            format!("{prefix}/agent/{name}"),
            content.as_bytes().to_vec(),
        );
    }
    let progress_path = format!("{prefix}/progress");
    let routes = Arc::new(routes);

    let (progress_tx, progress_rx) = mpsc::unbounded_channel();
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else {
                        break;
                    };
                    let routes = Arc::clone(&routes);
                    let progress_tx = progress_tx.clone();
                    let progress_path = progress_path.clone();
                    tokio::spawn(async move {
                        let req_bytes = tokio::time::timeout(
                            std::time::Duration::from_secs(10),
                            read_http_request(&mut stream),
                        )
                        .await
                        .ok()
                        .flatten();
                        let Some(buf) = req_bytes else {
                            return;
                        };
                        let raw_req = String::from_utf8_lossy(&buf);
                        let first_line = raw_req.lines().next().unwrap_or("");
                        let mut parts = first_line.split_whitespace();
                        let method = parts.next().unwrap_or("GET");
                        let path = parts.next().unwrap_or("/");

                        if method == "POST" && path == progress_path {
                            if let Some(idx) = raw_req.find("\r\n\r\n") {
                                let body_str = raw_req[idx + 4..].trim();
                                if let Ok(evt) = serde_json::from_str::<ProvisionProgressEvent>(body_str) {
                                    let _ = progress_tx.send(evt);
                                }
                            }
                            let _ = stream
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                                .await;
                            return;
                        }

                        if let Some(body) = routes.get(path) {
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(header.as_bytes()).await;
                            let _ = stream.write_all(body).await;
                        } else {
                            let _ = stream
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found")
                                .await;
                        }
                    });
                }
            }
        }
    });

    Ok((port, seed_token, progress_rx, shutdown_tx))
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Option<Vec<u8>> {
    const MAX_REQ_BYTES: usize = 64 * 1024;
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_len: usize = 0;

    loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        if buf.len() + n > MAX_REQ_BYTES {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let h_end = pos + 4;
            header_end = Some(h_end);
            let hdr_str = String::from_utf8_lossy(&buf[..h_end]);
            for line in hdr_str.lines() {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("Content-Length")
                {
                    content_len = v.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }
        if let Some(h_end) = header_end
            && buf.len() >= h_end.saturating_add(content_len)
        {
            break;
        }
    }
    if buf.is_empty() { None } else { Some(buf) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_nocloud_user_data_and_provision_script_for_all_distros() {
        for distro in DistroId::ALL {
            let spec = NoCloudSeedSpec {
                instance_id: format!("inst-{}", distro.as_str()),
                hostname: "tinsley-vm-lab".into(),
                guest_username: "tinsley-vm-lab".into(),
                root_password: "secret-root-pw".into(),
                distro,
                toolkits: vec![ToolkitId::NetCore, ToolkitId::Desktop],
                custom_packages: vec!["htop".into(), "ripgrep".into()],
                ssh_public_keys: vec!["ssh-ed25519 AAAA test@host".into()],
                rdp_password: "secret-rdp-pass".into(),
                host_proxy_port: Some(7890),
            };
            let ud = render_nocloud_user_data(&spec, 18080, "tok123");
            assert!(ud.contains("name: \"tinsley-vm-lab\""));
            assert!(ud.contains("Tinsley-VM cloud provisioning complete"));
            assert!(ud.contains("ssh_pwauth: false"));
            assert!(ud.contains("ssh-ed25519 AAAA test@host"));
            assert!(!ud.contains("[wheel, wireshark]") && !ud.contains("[sudo, wireshark]"));
            assert!(ud.contains(distro.sudo_group()));
            assert!(ud.contains("http://10.0.2.2:18080/tok123/provision.sh"));

            let script = render_provision_script(&spec, 18080, "tok123");
            assert!(script.contains("http://10.0.2.2:7890"));
            assert!(script.contains("tinsley-agent.service"));
            assert!(script.contains("ConditionPathExists=!/sys/firmware/qemu_fw_cfg"));
            assert!(EMBEDDED_AGENT_SERVICE.contains("Wants=systemd-modules-load.service"));
            assert!(script.contains("cloud-init-network"));
            assert!(script.contains("-r 0-2097151"));
            assert!(script.contains("speed_download"));
            if distro.pkg_manager() == "apt" {
                assert!(script.contains(r#"Acquire::Languages "none";"#));
                assert!(script.contains("--force-unsafe-io"));
                assert!(script.contains("fonts-wqy-microhei"));
                assert!(!script.contains("fonts-noto-cjk"));
                assert!(script.contains("linux-modules-extra-"));
                assert!(script.contains("depmod -a"));
            } else {
                assert!(script.contains("kernel-modules-"));
                assert!(script.contains("depmod -a"));
            }
            if distro == DistroId::Fedora42 {
                assert!(script.contains("mirrors.aliyun.com/fedora"));
                assert!(script.contains("archives.fedoraproject.org/pub/archive/fedora/linux"));
                assert!(!script.contains("mirrors.tuna.tsinghua.edu.cn/fedora"));
                assert!(!script.contains("mirrors.ustc.edu.cn/fedora"));
            }
            assert!(!script.contains("cloud-init clean"));
            assert!(script.contains("systemctl mask \"$unit\""));
            assert!(script.contains("/etc/fstab.tinsley.bak"));
            assert!(script.contains("05-tinsley.network"));
            assert!(script.contains("MACAddress=52:54:00:12:34:56"));
            assert!(!script.contains("disable nginx"));
            assert!(script.contains("/var/lib/tinsley/fastboot-v1"));
            assert!(script.contains("TINSLEY_USER='tinsley-vm-lab'"));
            assert!(script.contains("printf 'root:%s\\n' 'secret-root-pw' | chpasswd"));
            assert!(script.contains("rm -f /tmp/tinsley-provision.sh"));
            assert!(ud.contains("/etc/skel/.zshrc"));
            assert!(script.contains("zsh-autosuggestions"));
            assert!(script.contains("usermod -s \"$ZSH_BIN\" \"$TINSLEY_USER\""));
            assert!(script.contains("-- "));
            assert!(script.contains("htop ripgrep"));
            assert!(script.contains(&format!(r#"{{"distro":"{}"}}"#, distro.as_str())));
        }
    }

    #[tokio::test]
    async fn nocloud_seed_server_serves_assets_and_receives_progress() {
        let spec = NoCloudSeedSpec {
            instance_id: "test-1".into(),
            hostname: "tinsley".into(),
            guest_username: "tinsley".into(),
            root_password: "root-test-password".into(),
            distro: DistroId::Ubuntu2404,
            toolkits: vec![ToolkitId::NetCore],
            custom_packages: vec![],
            ssh_public_keys: vec![],
            rdp_password: "1234567890123456".into(),
            host_proxy_port: None,
        };
        let (port, token, mut rx, shutdown) = spawn_nocloud_seed_server(spec).await.unwrap();

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        // Unauthenticated root path must return 404
        let unauth = client
            .get(format!("http://127.0.0.1:{port}/user-data"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status().as_u16(), 404);

        let ud = client
            .get(format!("http://127.0.0.1:{port}/{token}/user-data"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(ud.contains("#cloud-config"));
        assert!(ud.contains("\"1234567890123456\""));

        let agent_app = client
            .get(format!("http://127.0.0.1:{port}/{token}/agent/app.py"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(agent_app.contains("create_app"));

        let post = client
            .post(format!("http://127.0.0.1:{port}/{token}/progress"))
            .json(&ProvisionProgressEvent {
                step: 2,
                total: 6,
                stage: "base".into(),
                message: "Installing runtime".into(),
            })
            .send()
            .await
            .unwrap();
        assert!(post.status().is_success());

        let evt = rx.recv().await.unwrap();
        assert_eq!(evt.step, 2);
        assert_eq!(evt.stage, "base");

        let _ = shutdown.send(());
    }

    #[test]
    fn desktop_packages_include_icons_wallpapers_and_gnome_bridge() {
        let deb = resolve_toolkit_packages(DistroId::Debian13, &[ToolkitId::Desktop]);
        assert!(deb.contains(&"desktop-base".to_string()));
        assert!(deb.contains(&"librsvg2-common".to_string()));
        assert!(deb.contains(&"elementary-xfce-icon-theme".to_string()));
        assert!(deb.contains(&"greybird-gtk-theme".to_string()));

        let ubu = resolve_toolkit_packages(DistroId::Ubuntu2404, &[ToolkitId::Desktop]);
        assert!(ubu.contains(&"ubuntu-wallpapers".to_string()));
        assert!(ubu.contains(&"yaru-theme-icon".to_string()));
        assert!(ubu.contains(&"yaru-theme-gtk".to_string()));

        let kali = resolve_toolkit_packages(DistroId::Kali, &[ToolkitId::Desktop]);
        assert!(kali.contains(&"kali-themes".to_string()));
        assert!(kali.contains(&"papirus-icon-theme".to_string()));

        let fed = resolve_toolkit_packages(DistroId::Fedora42, &[ToolkitId::Desktop]);
        assert!(fed.contains(&"fedora-backgrounds".to_string()));
        assert!(fed.contains(&"librsvg2".to_string()));
        assert!(fed.contains(&"adwaita-icon-theme".to_string()));

        // Requesting GNOME in custom_packages without ToolkitId::Desktop must auto-add VNC/xrdp bridge
        let spec = NoCloudSeedSpec {
            instance_id: "gnome-1".into(),
            hostname: "tinsley".into(),
            guest_username: "tinsley".into(),
            root_password: "".into(),
            distro: DistroId::Debian13,
            toolkits: vec![ToolkitId::NetCore],
            custom_packages: vec!["gnome-core".into()],
            ssh_public_keys: vec![],
            rdp_password: "pw".into(),
            host_proxy_port: None,
        };
        let script = render_provision_script(&spec, 18080, "tok");
        assert!(script.contains("gnome-core"));
        assert!(script.contains("tigervnc-standalone-server"));
        assert!(script.contains("librsvg2-common"));
        assert!(script.contains("gtk-update-icon-cache"));

        // Requesting DNF MATE / LXQt session packages must also auto-add DNF VNC/xrdp bridge
        for de_pkg in ["mate-session-manager", "lxqt-session", "xfce4-session"] {
            let dnf_spec = NoCloudSeedSpec {
                distro: DistroId::Fedora42,
                custom_packages: vec![de_pkg.into()],
                ..spec.clone()
            };
            let dnf_script = render_provision_script(&dnf_spec, 18080, "tok");
            assert!(
                dnf_script.contains("tigervnc-server"),
                "expected DNF VNC bridge for {de_pkg}"
            );
            assert!(
                dnf_script.contains("librsvg2"),
                "expected DNF librsvg2 bridge for {de_pkg}"
            );
        }
    }
}
