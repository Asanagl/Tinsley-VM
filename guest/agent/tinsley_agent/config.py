"""Runtime configuration and QEMU fw_cfg loader for tinsley-agent."""

from __future__ import annotations

import ipaddress
import json
import logging
import os
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

DEFAULT_FW_CFG_PATH = "/sys/firmware/qemu_fw_cfg/by_name/opt/tinsley/runtime/raw"
_VALID_USERNAME_RE = re.compile(r"^[a-z_][a-z0-9_-]{0,31}$")
_RESERVED_USERNAMES = frozenset({
    "root", "daemon", "bin", "sys", "sync", "games", "man", "lp", "mail", "news",
    "uucp", "proxy", "www-data", "backup", "list", "irc", "nobody",
    "systemd-network", "systemd-resolve", "sshd", "messagebus", "polkitd", "xrdp",
})
logger = logging.getLogger("tinsley_agent.config")


def sanitize_guest_username(raw: Any) -> str:
    """Validate POSIX guest username from fw_cfg, falling back to legacy 'tinsley'."""
    if not isinstance(raw, str):
        return "tinsley"
    candidate = raw.strip().lower()
    if _VALID_USERNAME_RE.match(candidate) and candidate not in _RESERVED_USERNAMES:
        return candidate
    return "tinsley"


def detect_os_release(os_release_path: Path = Path("/etc/os-release")) -> dict[str, str]:
    """Identify normalized distro_id (debian13|ubuntu2404|centos_stream9|fedora42|kali) and pkg_manager."""
    if not os_release_path.is_file():
        return {"distro_id": "debian13", "pkg_manager": "apt"}

    kv: dict[str, str] = {}
    for line in os_release_path.read_text(encoding="utf-8", errors="replace").splitlines():
        line = line.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        k, v = line.split("=", 1)
        kv[k.strip()] = v.strip().strip('"').strip("'").lower()

    os_id = kv.get("ID", "")
    version_id = kv.get("VERSION_ID", "")
    if os_id == "ubuntu":
        return {"distro_id": "ubuntu2404", "pkg_manager": "apt"}
    if os_id == "kali":
        return {"distro_id": "kali", "pkg_manager": "apt"}
    if os_id in ("centos", "centos-stream", "rhel"):
        return {"distro_id": "centos_stream9", "pkg_manager": "dnf"}
    if os_id == "fedora":
        return {"distro_id": "fedora42", "pkg_manager": "dnf"}
    if os_id == "debian" or version_id == "13":
        return {"distro_id": "debian13", "pkg_manager": "apt"}
    return {"distro_id": "debian13", "pkg_manager": "apt"}


@dataclass
class RuntimeConfig:
    """Configuration loaded from QEMU fw_cfg and environment overrides."""

    agent_token: str = ""
    ssh_public_keys: list[str] = field(default_factory=list)
    desktop_mode: str = "none"  # "none" | "vnc" | "xrdp"
    host_proxy_port: int | None = None
    auto_apt_mirror: bool = True
    vnc_password: str | None = None
    rdp_password: str | None = None
    guest_username: str = "tinsley"
    root_password: str | None = None
    distro: str = ""
    listen_host: str = "0.0.0.0"
    listen_port: int = 7700
    home_root: Path = field(default_factory=lambda: Path("/home/tinsley"))
    home_device: str = "/dev/vdb"
    home_mount: Path = field(default_factory=lambda: Path("/home"))
    proc_root: Path = field(default_factory=lambda: Path("/proc"))
    sys_net_root: Path = field(default_factory=lambda: Path("/sys/class/net"))
    apt_sources_path: Path = field(
        default_factory=lambda: Path("/etc/apt/sources.list.d/debian.sources")
    )
    apt_proxy_conf_path: Path = field(
        default_factory=lambda: Path("/etc/apt/apt.conf.d/99tinsley-proxy")
    )
    profile_proxy_path: Path = field(
        default_factory=lambda: Path("/etc/profile.d/tinsley-proxy.sh")
    )
    dnf_conf_path: Path = field(
        default_factory=lambda: Path("/etc/dnf/dnf.conf")
    )
    state_dir: Path = field(default_factory=lambda: Path("/var/lib/tinsley"))
    network_mode: str = "nat"
    primary_subnet_cidr: str = "10.0.2.0/24"
    primary_ip: str = "10.0.2.15"
    primary_gateway: str = "10.0.2.2"
    primary_dns: str = "10.0.2.3"
    primary_mac: str = ""
    lan_subnet_cidr: str | None = None
    lan_ip: str | None = None
    lan_mac: str | None = None
    systemd_network_dir: Path = field(default_factory=lambda: Path("/etc/systemd/network"))

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> "RuntimeConfig":
        """Build RuntimeConfig from parsed fw_cfg JSON payload."""
        keys: list[str] = []
        raw_keys = data.get("ssh_public_keys") or data.get("ssh_pubkeys")
        if isinstance(raw_keys, list):
            keys = [str(k).strip() for k in raw_keys if str(k).strip()]
        elif isinstance(data.get("ssh_public_key"), str) and data["ssh_public_key"].strip():
            keys = [data["ssh_public_key"].strip()]

        proxy_port = data.get("host_proxy_port")
        if isinstance(proxy_port, bool):
            proxy_port = None
        elif proxy_port is not None:
            try:
                proxy_port = int(proxy_port)
            except (TypeError, ValueError):
                proxy_port = None

        guest_user = sanitize_guest_username(data.get("guest_username"))
        net_raw = data.get("network") if isinstance(data.get("network"), dict) else {}

        def _valid_ipv4(val: Any, fallback: str) -> str:
            if not isinstance(val, str) or not val.strip():
                return fallback
            try:
                return str(ipaddress.IPv4Address(val.strip()))
            except ValueError:
                return fallback

        def _valid_cidr(val: Any, fallback: str) -> str:
            if not isinstance(val, str) or not val.strip():
                return fallback
            try:
                return str(ipaddress.IPv4Network(val.strip(), strict=False))
            except ValueError:
                return fallback

        def _opt_ipv4(val: Any) -> str | None:
            if not isinstance(val, str) or not val.strip():
                return None
            try:
                return str(ipaddress.IPv4Address(val.strip()))
            except ValueError:
                return None

        def _opt_cidr(val: Any) -> str | None:
            if not isinstance(val, str) or not val.strip():
                return None
            try:
                return str(ipaddress.IPv4Network(val.strip(), strict=False))
            except ValueError:
                return None

        raw_mode = str(net_raw.get("mode") or "nat").strip().lower()
        net_mode = raw_mode if raw_mode in ("nat", "sandbox", "custom_lan") else "nat"
        raw_pmac = str(net_raw.get("primary_mac") or "").strip().lower()
        raw_lmac = str(net_raw.get("lan_mac") or "").strip().lower()
        mac_re = re.compile(r"^[0-9a-f]{2}(:[0-9a-f]{2}){5}$")
        return cls(
            agent_token=str(data.get("agent_token") or data.get("token") or ""),
            ssh_public_keys=keys,
            desktop_mode=str(data.get("desktop_mode") or "none"),
            host_proxy_port=proxy_port,
            auto_apt_mirror=bool(data.get("auto_apt_mirror", True)),
            vnc_password=(str(data["vnc_password"]) if data.get("vnc_password") else None),
            rdp_password=(str(data["rdp_password"]) if data.get("rdp_password") else None),
            guest_username=guest_user,
            root_password=(str(data["root_password"]) if data.get("root_password") else None),
            home_root=Path("/home") / guest_user,
            distro=str(data.get("distro") or ""),
            listen_host=os.environ.get("TINSLEY_AGENT_HOST", "0.0.0.0"),
            listen_port=int(os.environ.get("TINSLEY_AGENT_PORT", "7700")),
            network_mode=net_mode,
            primary_subnet_cidr=_valid_cidr(net_raw.get("primary_subnet_cidr"), "10.0.2.0/24"),
            primary_ip=_valid_ipv4(net_raw.get("primary_ip"), "10.0.2.15"),
            primary_gateway=_valid_ipv4(net_raw.get("primary_gateway"), "10.0.2.2"),
            primary_dns=_valid_ipv4(net_raw.get("primary_dns"), "10.0.2.3"),
            primary_mac=(raw_pmac if mac_re.match(raw_pmac) else ""),
            lan_subnet_cidr=_opt_cidr(net_raw.get("lan_subnet_cidr")),
            lan_ip=_opt_ipv4(net_raw.get("lan_ip")),
            lan_mac=(raw_lmac if mac_re.match(raw_lmac) else None),
        )


def load_fw_cfg(fw_cfg_path: str | Path | None = None) -> RuntimeConfig:
    """Load runtime configuration from QEMU fw_cfg or TINSLEY_FW_CFG_PATH fallback."""
    candidate = (
        Path(fw_cfg_path)
        if fw_cfg_path is not None
        else Path(os.environ.get("TINSLEY_FW_CFG_PATH", DEFAULT_FW_CFG_PATH))
    )

    data: dict[str, Any] = {}
    if candidate.is_file():
        try:
            raw_text = candidate.read_text(encoding="utf-8", errors="replace").strip("\x00\r\n\t ")
            if raw_text:
                parsed = json.loads(raw_text)
                if isinstance(parsed, dict):
                    data = parsed
        except (OSError, json.JSONDecodeError, ValueError, TypeError) as exc:
            logger.warning("Failed to parse fw_cfg at %s: %s", candidate, exc)

    cfg = RuntimeConfig.from_dict(data)
    env_token = os.environ.get("TINSLEY_AGENT_TOKEN")
    if env_token:
        cfg.agent_token = env_token
    if os.environ.get("TINSLEY_HOME_ROOT"):
        cfg.home_root = Path(os.environ["TINSLEY_HOME_ROOT"])
    return cfg
