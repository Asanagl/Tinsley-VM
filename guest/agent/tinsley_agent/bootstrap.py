"""First-boot and runtime provisioning for tinsley-agent."""

from __future__ import annotations

import asyncio
import ipaddress
import logging
import os
import shutil
from pathlib import Path
from typing import Any, Awaitable, Callable

from .apt_mirror import select_fastest_mirror
from .config import RuntimeConfig
from .desktop import generate_vnc_passwd_bytes
from .files import chown_guest
from .proxy import apply_proxy

logger = logging.getLogger("tinsley_agent.bootstrap")

CommandRunner = Callable[[list[str]], Awaitable[tuple[int, str, str]]]


async def default_run_cmd(cmd: list[str]) -> tuple[int, str, str]:
    """Run a system command asynchronously and capture exit code, stdout, stderr."""
    proc = await asyncio.create_subprocess_exec(
        *cmd,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
    )
    out, err = await proc.communicate()
    return (
        proc.returncode or 0,
        out.decode("utf-8", errors="replace"),
        err.decode("utf-8", errors="replace"),
    )


ZSHRC_MARKER = "# >>> tinsley-vm-zshrc v1"

DEFAULT_ZSHRC = """# >>> tinsley-vm-zshrc v1
# Crafted interactive Zsh profile for Tinsley-VM (offline-safe, zero Nerd Font required)
[[ -o interactive ]] || return

# History
HISTFILE="${HOME}/.zsh_history"
HISTSIZE=20000
SAVEHIST=20000
setopt APPEND_HISTORY SHARE_HISTORY EXTENDED_HISTORY
setopt HIST_IGNORE_ALL_DUPS HIST_IGNORE_SPACE HIST_REDUCE_BLANKS HIST_VERIFY

# Navigation & ergonomics
setopt AUTO_CD AUTO_PUSHD PUSHD_IGNORE_DUPS PUSHD_SILENT
setopt INTERACTIVE_COMMENTS EXTENDED_GLOB NO_BEEP COMPLETE_IN_WORD ALWAYS_TO_END

# Completion system with arrow-key menu, caching & case-insensitive matching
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

# Keybindings (xterm-256color friendly)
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

# Prompt with git branch (vcs_info), non-zero exit badge & universal glyph
setopt PROMPT_SUBST
zstyle ':vcs_info:*' enable git
zstyle ':vcs_info:git:*' formats ' %F{magenta}%b%f'
precmd() {
  vcs_info
  printf '\\033]0;%s@%s: %s\\007' "${USER}" "${HOST%%.*}" "${(%):-%~}"
  printf '\\033]7;file://%s%s\\007' "${HOST}" "${PWD}"
}
PROMPT='%(?..%F{red}[%?]%f )%F{green}%n@%m%f %F{cyan}%~%f${vcs_info_msg_0_} %(!.%F{red}#%f.%F{blue}›%f) '

# Practical aliases
alias ll='ls -alFh --color=auto'
alias la='ls -AF --color=auto'
alias l='ls -CF --color=auto'
alias grep='grep --color=auto'
alias ip='ip -color=auto'
alias ..='cd ..'
alias ...='cd ../..'
alias ports='ss -tulpn'

# Source host proxy environment if configured
[[ -r /etc/profile.d/tinsley-proxy.sh ]] && source /etc/profile.d/tinsley-proxy.sh

# Optional plugins (loaded automatically when installed)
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
"""

_ZSH_AUTOSUGGEST_PATHS = (
    "/usr/share/zsh-autosuggestions/zsh-autosuggestions.zsh",
    "/usr/share/zsh/plugins/zsh-autosuggestions/zsh-autosuggestions.zsh",
)
_ZSH_SYNTAX_PATHS = (
    "/usr/share/zsh-syntax-highlighting/zsh-syntax-highlighting.zsh",
    "/usr/share/zsh/plugins/zsh-syntax-highlighting/zsh-syntax-highlighting.zsh",
)
_FZF_BINDINGS_PATHS = (
    "/usr/share/doc/fzf/examples/key-bindings.zsh",
    "/usr/share/fzf/shell/key-bindings.zsh",
)


def _find_zsh_binary() -> str | None:
    for candidate in (shutil.which("zsh"), "/usr/bin/zsh", "/bin/zsh"):
        if candidate and os.path.isfile(candidate) and os.access(candidate, os.X_OK):
            return candidate
    return None


def detect_shell_status(home_root: Path | None = None) -> dict[str, Any]:
    """Inspect installed Zsh shell and completion plugins without spawning subprocesses."""
    zsh_bin = _find_zsh_binary()
    zshrc_ok = False
    if home_root is not None:
        zshrc_path = home_root / ".zshrc"
        if zshrc_path.is_file():
            try:
                head = zshrc_path.read_text(encoding="utf-8", errors="replace")[:512]
                zshrc_ok = bool(head.strip())
            except OSError:
                zshrc_ok = False
    return {
        "default": "zsh" if zsh_bin else "bash",
        "zsh_installed": bool(zsh_bin),
        "autosuggestions": any(os.path.isfile(p) for p in _ZSH_AUTOSUGGEST_PATHS),
        "syntax_highlighting": any(os.path.isfile(p) for p in _ZSH_SYNTAX_PATHS),
        "fzf": bool(shutil.which("fzf")) or any(os.path.isfile(p) for p in _FZF_BINDINGS_PATHS),
        "zshrc_configured": zshrc_ok,
    }


def ensure_zsh_profile(cfg: RuntimeConfig, *, force: bool = False) -> bool:
    """Install crafted ~/.zshrc without clobbering user-customized files lacking our marker."""
    if not cfg.home_root.is_dir():
        try:
            cfg.home_root.mkdir(parents=True, exist_ok=True)
        except OSError:
            return False

    cache_dir = cfg.home_root / ".cache" / "zsh"
    try:
        cache_dir.mkdir(parents=True, exist_ok=True)
    except OSError:
        pass

    zshrc = cfg.home_root / ".zshrc"
    should_write = force or not zshrc.exists()
    if not should_write:
        try:
            existing = zshrc.read_text(encoding="utf-8", errors="replace")
            if not existing.strip() or existing.lstrip().startswith(ZSHRC_MARKER):
                should_write = existing != DEFAULT_ZSHRC
        except OSError:
            return False

    if not should_write:
        return False

    zshrc.write_text(DEFAULT_ZSHRC, encoding="utf-8")
    if os.name == "posix":
        os.chmod(zshrc, 0o644)
        chown_guest(zshrc, cfg.guest_username)
        chown_guest(cfg.home_root / ".cache", cfg.guest_username, recursive=True)
    return True


async def setup_zsh_shell(
    cfg: RuntimeConfig,
    run_cmd: CommandRunner = default_run_cmd,
) -> dict[str, Any]:
    """Install zsh + optional completion plugins, write ~/.zshrc, and set login shell to zsh."""
    logs: list[str] = []
    optional_pkgs = ("zsh-autosuggestions", "zsh-syntax-highlighting", "fzf")
    zsh_installed = _find_zsh_binary() is not None

    if os.name == "posix" or run_cmd is not default_run_cmd:
        if shutil.which("apt-get") or run_cmd is not default_run_cmd:
            env_prefix = ["env", "DEBIAN_FRONTEND=noninteractive"]
            apt_opts = [
                "-y",
                "--no-install-recommends",
                "-o",
                "Dpkg::Options::=--force-confdef",
                "-o",
                "Dpkg::Options::=--force-confold",
            ]
            if not zsh_installed or not detect_shell_status(cfg.home_root)["autosuggestions"]:
                rc, out, err = await run_cmd([*env_prefix, "apt-get", "update"])
                logs.append(f"apt-get update -> {rc}")
                if err.strip():
                    logs.append(err.strip()[:400])
                if not zsh_installed:
                    rc, out, err = await run_cmd([*env_prefix, "apt-get", "install", *apt_opts, "zsh"])
                    logs.append(f"apt-get install zsh -> {rc}")
                    if rc != 0:
                        if out.strip():
                            logs.append(out.strip()[:400])
                        if err.strip():
                            logs.append(err.strip()[:400])
                        return {
                            "ok": False,
                            "shell": detect_shell_status(cfg.home_root),
                            "log": "\n".join(logs),
                        }
                for pkg in optional_pkgs:
                    rc, _, err = await run_cmd([*env_prefix, "apt-get", "install", *apt_opts, pkg])
                    logs.append(f"apt-get install {pkg} -> {rc}")
                    if rc != 0 and err.strip():
                        logs.append(err.strip()[:200])
        elif shutil.which("dnf"):
            if not zsh_installed:
                rc, _, err = await run_cmd(["dnf", "install", "-y", "zsh"])
                logs.append(f"dnf install zsh -> {rc}")
                if rc != 0:
                    if err.strip():
                        logs.append(err.strip()[:400])
                    return {
                        "ok": False,
                        "shell": detect_shell_status(cfg.home_root),
                        "log": "\n".join(logs),
                    }
            for pkg in optional_pkgs:
                rc, _, err = await run_cmd(["dnf", "install", "-y", pkg])
                logs.append(f"dnf install {pkg} -> {rc}")
                if rc != 0 and err.strip():
                    logs.append(err.strip()[:200])

    wrote = ensure_zsh_profile(cfg)
    if wrote:
        logs.append("wrote ~/.zshrc")

    zsh_bin = _find_zsh_binary() or "/usr/bin/zsh"
    user = (cfg.guest_username or "tinsley").strip() or "tinsley"
    if os.name == "posix" and os.geteuid() == 0:
        for extra_rc in (Path("/etc/skel/.zshrc"), Path("/root/.zshrc")):
            if not extra_rc.exists():
                try:
                    extra_rc.write_text(DEFAULT_ZSHRC, encoding="utf-8")
                    os.chmod(extra_rc, 0o644)
                except OSError:
                    pass
    if (os.name == "posix" and _find_zsh_binary()) or run_cmd is not default_run_cmd:
        rc, _, err = await run_cmd(["usermod", "-s", zsh_bin, user])
        logs.append(f"usermod -s {zsh_bin} {user} -> {rc}")
        if rc != 0 and err.strip():
            logs.append(err.strip()[:200])
        if os.name == "posix" and os.geteuid() == 0:
            await run_cmd(["usermod", "-s", zsh_bin, "root"])

    return {
        "ok": True,
        "shell": detect_shell_status(cfg.home_root),
        "log": "\n".join(logs),
    }


async def ensure_home_disk(
    cfg: RuntimeConfig,
    run_cmd: CommandRunner = default_run_cmd,
) -> bool:
    """Format (on first boot) and mount /dev/vdb to /home, then initialize /home/tinsley."""
    if os.name != "posix":
        cfg.home_root.mkdir(parents=True, exist_ok=True)
        (cfg.home_root / "captures").mkdir(parents=True, exist_ok=True)
        return False

    device = cfg.home_device
    mount_point = cfg.home_mount

    if Path(device).exists():
        rc, _, _ = await run_cmd(["mountpoint", "-q", str(mount_point)])
        if rc != 0:
            blkid_rc, blkid_out, _ = await run_cmd(["blkid", "-o", "value", "-s", "TYPE", device])
            if blkid_rc != 0 or not blkid_out.strip():
                logger.info("Formatting %s as ext4 for /home", device)
                await run_cmd(["mkfs.ext4", "-F", "-L", "tinsley-home", device])

            mount_point.mkdir(parents=True, exist_ok=True)
            mount_rc, _, mount_err = await run_cmd(["mount", device, str(mount_point)])
            if mount_rc != 0:
                logger.warning("Failed to mount %s: %s", device, mount_err)

    # Initialize /home/tinsley from /etc/skel if needed
    first_init = not cfg.home_root.exists() or not (cfg.home_root / ".bashrc").exists()
    cfg.home_root.mkdir(parents=True, exist_ok=True)
    (cfg.home_root / "captures").mkdir(parents=True, exist_ok=True)
    (cfg.home_root / "Desktop").mkdir(parents=True, exist_ok=True)

    skel = Path("/etc/skel")
    if first_init and skel.is_dir():
        for item in skel.iterdir():
            dest = cfg.home_root / item.name
            if item.is_dir():
                shutil.copytree(item, dest, dirs_exist_ok=True)
            elif not dest.exists():
                shutil.copy2(item, dest)
    else:
        skel_desktop = skel / "Desktop"
        if skel_desktop.is_dir():
            for desktop_file in skel_desktop.glob("*.desktop"):
                dest = cfg.home_root / "Desktop" / desktop_file.name
                if not dest.exists():
                    shutil.copy2(desktop_file, dest)
                    chown_guest(dest, cfg.guest_username)

    chown_guest(cfg.home_root, cfg.guest_username, recursive=first_init)
    chown_guest(cfg.home_root / "captures", cfg.guest_username)
    chown_guest(cfg.home_root / "Desktop", cfg.guest_username)
    if shutil.which("restorecon"):
        if first_init:
            await run_cmd(["restorecon", "-RF", str(cfg.home_mount)])
        await run_cmd(["restorecon", "-RF", str(cfg.home_root)])
    return True


async def ensure_root_resized(run_cmd: CommandRunner = default_run_cmd) -> None:
    """Expand root partition and ext4/xfs/btrfs filesystem idempotently."""
    if os.name != "posix" and run_cmd is default_run_cmd:
        return
    rc, out, _ = await run_cmd(["findmnt", "-n", "-v", "-o", "SOURCE", "/"])
    raw_dev = out.strip() if rc == 0 else ""
    root_dev = raw_dev.split("[", 1)[0].strip()
    if not root_dev.startswith("/dev/"):
        return

    # e.g. /dev/vda1 -> disk /dev/vda, part 1 (or /dev/nvme0n1p1 -> /dev/nvme0n1, 1)
    disk = root_dev.rstrip("0123456789")
    part = root_dev[len(disk) :]
    if disk.endswith("p") and len(disk) >= 2 and disk[-2].isdigit():
        disk = disk[:-1]
    if disk and part.isdigit():
        await run_cmd(["growpart", disk, part])

    fs_rc, fs_out, _ = await run_cmd(["findmnt", "-n", "-o", "FSTYPE", "/"])
    fstype = fs_out.strip().lower() if fs_rc == 0 else "ext4"
    if fstype == "xfs":
        await run_cmd(["xfs_growfs", "/"])
    elif fstype == "btrfs":
        await run_cmd(["btrfs", "filesystem", "resize", "max", "/"])
    else:
        await run_cmd(["resize2fs", root_dev])


_CTL_LINE_CHARS = ("\r", "\n", "\x00", "\u0085", "\u2028", "\u2029")
_MANAGED_SSH_START = "# >>> tinsley-managed-keys"
_MANAGED_SSH_END = "# <<< tinsley-managed-keys"


def _has_control_newline(value: str) -> bool:
    return any(ch in value for ch in _CTL_LINE_CHARS)


def configure_ssh_authorized_keys(cfg: RuntimeConfig) -> Path | None:
    """Write fw_cfg SSH public keys to /home/tinsley/.ssh/authorized_keys in a managed block."""
    if not cfg.ssh_public_keys:
        return None

    clean_keys = [
        k.strip()
        for k in cfg.ssh_public_keys
        if k.strip() and not _has_control_newline(k.strip())
    ]
    if not clean_keys:
        return None

    ssh_dir = cfg.home_root / ".ssh"
    ssh_dir.mkdir(parents=True, exist_ok=True)
    auth_keys_path = ssh_dir / "authorized_keys"

    existing: list[str] = []
    if auth_keys_path.is_file():
        existing = [
            line.strip()
            for line in auth_keys_path.read_text(encoding="utf-8", errors="replace").splitlines()
            if line.strip() and line.strip() not in (_MANAGED_SSH_START, _MANAGED_SSH_END)
        ]

    merged = list(dict.fromkeys([*existing, *clean_keys]))
    auth_keys_path.write_text("\n".join(merged) + "\n", encoding="utf-8")

    if os.name == "posix":
        os.chmod(ssh_dir, 0o700)
        os.chmod(auth_keys_path, 0o600)
        chown_guest(ssh_dir, cfg.guest_username, recursive=True)
        if shutil.which("restorecon"):
            import subprocess

            subprocess.run(["restorecon", "-RF", str(ssh_dir)], check=False)

    return auth_keys_path


async def configure_desktop_credentials(
    cfg: RuntimeConfig,
    run_cmd: CommandRunner = default_run_cmd,
) -> None:
    """Apply per-install guest/root/VNC/RDP passwords injected via fw_cfg when running on POSIX."""
    if os.name != "posix" and run_cmd is default_run_cmd:
        return

    user = (cfg.guest_username or "tinsley").strip() or "tinsley"
    if cfg.rdp_password and not _has_control_newline(cfg.rdp_password) and shutil.which("chpasswd"):
        proc = await asyncio.create_subprocess_exec(
            "chpasswd",
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
        )
        await proc.communicate(f"{user}:{cfg.rdp_password}\n".encode("utf-8"))

    if cfg.root_password and not _has_control_newline(cfg.root_password) and shutil.which("chpasswd"):
        proc = await asyncio.create_subprocess_exec(
            "chpasswd",
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
        )
        await proc.communicate(f"root:{cfg.root_password}\n".encode("utf-8"))

    if cfg.vnc_password and not _has_control_newline(cfg.vnc_password):
        vnc_dir = cfg.home_root / ".vnc"
        vnc_dir.mkdir(parents=True, exist_ok=True)
        passwd_path = vnc_dir / "passwd"
        out = await generate_vnc_passwd_bytes(cfg.vnc_password)
        if out:
            passwd_path.write_bytes(out)
            os.chmod(passwd_path, 0o600)
            chown_guest(vnc_dir, user, recursive=True)
            if shutil.which("restorecon"):
                await run_cmd(["restorecon", "-RF", str(vnc_dir)])


async def ensure_first_boot_apt_mirror(cfg: RuntimeConfig) -> None:
    """Run idempotent package mirror selection on first boot."""
    if not cfg.auto_apt_mirror:
        return
    marker = cfg.state_dir / "apt-mirror.done"
    if marker.exists():
        return
    try:
        await select_fastest_mirror(
            mirror="auto",
            distro_id=cfg.distro or None,
        )
        cfg.state_dir.mkdir(parents=True, exist_ok=True)
        marker.write_text("done\n", encoding="utf-8")
    except Exception as exc:
        logger.warning("First-boot mirror selection skipped: %s", exc)


def find_interface_by_mac(
    mac: str,
    sys_net_root: Path = Path("/sys/class/net"),
    exclude: set[str] | None = None,
) -> str | None:
    """Resolve a Linux interface name by reading /sys/class/net/*/address."""
    target = (mac or "").strip().lower()
    if not target or not sys_net_root.is_dir():
        return None
    skip = exclude or set()
    try:
        for entry in sorted(sys_net_root.iterdir()):
            if not entry.is_dir() or entry.name == "lo" or entry.name in skip:
                continue
            addr_file = entry / "address"
            if not addr_file.is_file():
                continue
            try:
                cur = addr_file.read_text(encoding="utf-8", errors="replace").strip().lower()
            except OSError:
                continue
            if cur == target:
                return entry.name
    except OSError:
        return None
    return None


def _cidr_prefix_len(cidr: str | None) -> int:
    if not cidr:
        return 24
    try:
        return int(ipaddress.IPv4Network(cidr, strict=False).prefixlen)
    except ValueError:
        return 24


async def configure_guest_network(
    cfg: RuntimeConfig,
    run_cmd: CommandRunner = default_run_cmd,
) -> dict[str, Any]:
    """Reconcile primary SLIRP interface and optional secondary LAN NIC from fw_cfg."""
    if os.name != "posix" and run_cmd is default_run_cmd:
        return {"applied": False, "primary_iface": None, "lan_iface": None}

    primary_prefix = _cidr_prefix_len(cfg.primary_subnet_cidr)
    primary_iface = find_interface_by_mac(cfg.primary_mac, cfg.sys_net_root)
    if not primary_iface:
        if (cfg.sys_net_root / "eth0").is_dir():
            primary_iface = "eth0"
        elif cfg.sys_net_root.is_dir():
            candidates = sorted(
                p.name for p in cfg.sys_net_root.iterdir() if p.is_dir() and p.name != "lo"
            )
            primary_iface = candidates[0] if candidates else None

    # Persist systemd-networkd units when directory exists
    if cfg.systemd_network_dir.is_dir() and cfg.primary_mac:
        primary_unit = (
            "[Match]\n"
            f"MACAddress={cfg.primary_mac}\n\n"
            "[Network]\n"
            f"Address={cfg.primary_ip}/{primary_prefix}\n"
            f"Gateway={cfg.primary_gateway}\n"
            f"DNS={cfg.primary_dns}\n"
        )
        try:
            (cfg.systemd_network_dir / "05-tinsley.network").write_text(
                primary_unit, encoding="utf-8"
            )
        except OSError as exc:
            logger.warning("Failed writing 05-tinsley.network: %s", exc)

    primary_changed = False
    if primary_iface:
        rc, out, _ = await run_cmd(["ip", "-4", "-o", "addr", "show", "dev", primary_iface])
        target_cidr = f"{cfg.primary_ip}/{primary_prefix}"
        if rc != 0 or target_cidr not in out:
            await run_cmd(["ip", "addr", "flush", "dev", primary_iface, "scope", "global"])
            await run_cmd(["ip", "addr", "add", target_cidr, "dev", primary_iface])
            await run_cmd(["ip", "link", "set", primary_iface, "up"])
            await run_cmd(
                ["ip", "route", "replace", "default", "via", cfg.primary_gateway, "dev", primary_iface]
            )
            primary_changed = True
            resolv = Path("/etc/resolv.conf")
            if os.name == "posix" and resolv.is_file() and not resolv.is_symlink():
                try:
                    existing = resolv.read_text(encoding="utf-8", errors="replace")
                    if f"nameserver {cfg.primary_dns}" not in existing:
                        resolv.write_text(f"nameserver {cfg.primary_dns}\n", encoding="utf-8")
                except OSError:
                    pass

    lan_unit_path = cfg.systemd_network_dir / "06-tinsley-lan.network"
    lan_iface: str | None = None
    if cfg.lan_ip and cfg.lan_mac:
        lan_prefix = _cidr_prefix_len(cfg.lan_subnet_cidr)
        if cfg.systemd_network_dir.is_dir():
            lan_unit = (
                "[Match]\n"
                f"MACAddress={cfg.lan_mac}\n\n"
                "[Network]\n"
                f"Address={cfg.lan_ip}/{lan_prefix}\n"
            )
            try:
                lan_unit_path.write_text(lan_unit, encoding="utf-8")
            except OSError as exc:
                logger.warning("Failed writing 06-tinsley-lan.network: %s", exc)

        exclude = {primary_iface} if primary_iface else set()
        lan_iface = find_interface_by_mac(cfg.lan_mac, cfg.sys_net_root, exclude=exclude)
        if lan_iface:
            target_lan_cidr = f"{cfg.lan_ip}/{lan_prefix}"
            await run_cmd(["ip", "addr", "flush", "dev", lan_iface, "scope", "global"])
            await run_cmd(["ip", "addr", "add", target_lan_cidr, "dev", lan_iface])
            await run_cmd(["ip", "link", "set", lan_iface, "up"])
    else:
        if lan_unit_path.exists():
            try:
                lan_unit_path.unlink()
            except OSError:
                pass

    return {
        "applied": True,
        "primary_iface": primary_iface,
        "primary_changed": primary_changed,
        "lan_iface": lan_iface,
    }


async def bootstrap_guest(
    cfg: RuntimeConfig,
    run_cmd: CommandRunner = default_run_cmd,
    *,
    run_apt_mirror: bool = True,
) -> None:
    """Execute idempotent startup provisioning steps."""
    await ensure_home_disk(cfg, run_cmd=run_cmd)
    resize_marker = cfg.state_dir / "root-resized.done"
    if not (os.name == "posix" and run_cmd is default_run_cmd and resize_marker.exists()):
        await ensure_root_resized(run_cmd=run_cmd)
        if os.name == "posix" and run_cmd is default_run_cmd:
            try:
                cfg.state_dir.mkdir(parents=True, exist_ok=True)
                resize_marker.write_text("done\n", encoding="utf-8")
            except OSError:
                pass
    configure_ssh_authorized_keys(cfg)
    ensure_zsh_profile(cfg)
    await configure_desktop_credentials(cfg, run_cmd=run_cmd)
    await configure_guest_network(cfg, run_cmd=run_cmd)

    proxy_enabled = (
        cfg.network_mode != "sandbox"
        and cfg.host_proxy_port is not None
        and cfg.host_proxy_port > 0
    )
    apply_proxy(
        enabled=proxy_enabled,
        port=cfg.host_proxy_port if proxy_enabled else None,
        apt_conf_path=cfg.apt_proxy_conf_path,
        profile_path=cfg.profile_proxy_path,
        dnf_conf_path=cfg.dnf_conf_path,
        gateway_ip=cfg.primary_gateway,
    )

    if run_apt_mirror and cfg.network_mode != "sandbox":
        await ensure_first_boot_apt_mirror(cfg)
