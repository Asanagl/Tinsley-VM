"""Host proxy synchronization for APT, DNF, sudo, and shell environments."""

from __future__ import annotations

import ipaddress
import os
import re
from pathlib import Path
from typing import Any

from .apt_mirror import atomic_write_text


def _sync_dnf_conf_proxy(dnf_conf_path: Path, proxy_url: str | None) -> None:
    if not dnf_conf_path.is_file():
        return
    lines = dnf_conf_path.read_text(encoding="utf-8", errors="replace").splitlines()
    filtered = [line for line in lines if not re.match(r"^\s*proxy\s*=", line)]
    if proxy_url:
        inserted = False
        out: list[str] = []
        for line in filtered:
            out.append(line)
            if not inserted and line.strip().lower() == "[main]":
                out.append(f"proxy={proxy_url}")
                inserted = True
        if not inserted:
            out = ["[main]", f"proxy={proxy_url}", *filtered]
        filtered = out
    atomic_write_text(dnf_conf_path, "\n".join(filtered) + "\n")


def apply_proxy(
    enabled: bool,
    port: int | None = None,
    apt_conf_path: Path = Path("/etc/apt/apt.conf.d/99tinsley-proxy"),
    profile_path: Path = Path("/etc/profile.d/tinsley-proxy.sh"),
    dnf_conf_path: Path = Path("/etc/dnf/dnf.conf"),
    gateway_ip: str = "10.0.2.2",
) -> dict[str, Any]:
    """Sync or clear http://<gateway_ip>:<port> in APT, DNF, and shell profile configs."""
    if not enabled:
        for p in (apt_conf_path, profile_path):
            if p.exists():
                p.unlink()
        _sync_dnf_conf_proxy(dnf_conf_path, None)
        for key in ("http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY", "no_proxy", "NO_PROXY"):
            os.environ.pop(key, None)
        return {
            "enabled": False,
            "proxy_url": None,
            "apt_conf_path": str(apt_conf_path),
            "profile_path": str(profile_path),
        }

    if isinstance(port, bool) or port is None or not (1 <= int(port) <= 65535):
        raise ValueError("Valid proxy port (1-65535) is required when enabled=true")

    try:
        gw = str(ipaddress.IPv4Address((gateway_ip or "10.0.2.2").strip()))
    except ValueError:
        gw = "10.0.2.2"
    proxy_url = f"http://{gw}:{int(port)}"
    no_proxy_val = f"localhost,127.0.0.1,{gw}"
    apt_content = (
        f'Acquire::http::Proxy "{proxy_url}";\n'
        f'Acquire::https::Proxy "{proxy_url}";\n'
    )
    profile_content = (
        f'export http_proxy="{proxy_url}"\n'
        f'export https_proxy="{proxy_url}"\n'
        f'export HTTP_PROXY="{proxy_url}"\n'
        f'export HTTPS_PROXY="{proxy_url}"\n'
        f'export no_proxy="{no_proxy_val}"\n'
        f'export NO_PROXY="{no_proxy_val}"\n'
    )

    if apt_conf_path.parent.is_dir() or apt_conf_path != Path("/etc/apt/apt.conf.d/99tinsley-proxy"):
        atomic_write_text(apt_conf_path, apt_content)
    atomic_write_text(profile_path, profile_content)
    _sync_dnf_conf_proxy(dnf_conf_path, proxy_url)
    os.environ["http_proxy"] = proxy_url
    os.environ["https_proxy"] = proxy_url
    os.environ["HTTP_PROXY"] = proxy_url
    os.environ["HTTPS_PROXY"] = proxy_url
    os.environ["no_proxy"] = no_proxy_val
    os.environ["NO_PROXY"] = no_proxy_val

    return {
        "enabled": True,
        "proxy_url": proxy_url,
        "apt_conf_path": str(apt_conf_path),
        "profile_path": str(profile_path),
    }
