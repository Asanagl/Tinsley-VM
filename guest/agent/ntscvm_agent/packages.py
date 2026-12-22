"""Cross-distro modular toolkit catalog and package installer for ntscvm-agent."""

from __future__ import annotations

import asyncio
import os
import shutil
from pathlib import Path
from typing import Any, Awaitable, Callable

from .bootstrap import configure_desktop_credentials
from .config import RuntimeConfig, detect_os_release

CommandRunner = Callable[[list[str]], Awaitable[tuple[int, str, str]]]
_INSTALL_LOCK = asyncio.Lock()


async def _default_run_cmd(cmd: list[str]) -> tuple[int, str, str]:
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


TOOLKIT_CATALOG: list[dict[str, Any]] = [
    {
        "id": "net_core",
        "name": "Networking Core",
        "apt": [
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
        "dnf": [
            "iproute",
            "net-tools",
            "iputils",
            "traceroute",
            "mtr",
            "ethtool",
            "nmap-ncat",
            "socat",
            "curl",
            "wget",
            "bind-utils",
            "whois",
            "iperf3",
            "nftables",
            "iptables-nft",
            "conntrack-tools",
            "bridge-utils",
        ],
    },
    {
        "id": "packet_sec",
        "name": "Packet & Security",
        "apt": [
            "tcpdump",
            "tshark",
            "nmap",
            "hping3",
            "python3-scapy",
        ],
        "kali_extra_apt": [
            "masscan",
            "netdiscover",
            "sqlmap",
        ],
        "dnf": [
            "tcpdump",
            "wireshark-cli",
            "nmap",
            "python3-scapy",
        ],
    },
    {
        "id": "web_lab",
        "name": "Services & Targets",
        "apt": [
            "nginx-light",
            "dnsmasq-base",
            "lftp",
            "telnet",
            "jq",
            "python3-pip",
        ],
        "dnf": [
            "nginx",
            "dnsmasq",
            "lftp",
            "telnet",
            "jq",
            "python3-pip",
        ],
    },
    {
        "id": "dev_build",
        "name": "Dev & Build",
        "apt": [
            "git",
            "vim",
            "nano",
            "tmux",
            "build-essential",
            "python3-venv",
            "bash-completion",
        ],
        "dnf": [
            "git",
            "vim-enhanced",
            "nano",
            "tmux",
            "gcc",
            "gcc-c++",
            "make",
            "bash-completion",
        ],
    },
    {
        "id": "desktop",
        "name": "Lightweight Desktop (XFCE + Wireshark)",
        "apt": [
            "xfce4-session",
            "xfwm4",
            "xfdesktop4",
            "xfce4-panel",
            "xfce4-settings",
            "thunar",
            "xfce4-terminal",
            "adwaita-icon-theme",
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
            "firefox-esr",
            "fonts-wqy-microhei",
        ],
        "ubuntu_override_apt": {
            "firefox-esr": "firefox",
        },
        "kali_override_apt": {
            "firefox-esr": "firefox-esr",
        },
        "dnf": [
            "xfce4-session",
            "xfwm4",
            "xfce4-panel",
            "xfdesktop",
            "xfce4-settings",
            "xfce4-terminal",
            "Thunar",
            "dbus-x11",
            "tigervnc-server-minimal",
            "xorg-x11-xauth",
            "xrdp",
            "xorgxrdp",
            "novnc",
            "python3-websockify",
            "wireshark",
            "firefox",
            "google-noto-sans-cjk-ttc-fonts",
        ],
    },
]


def resolve_packages_for_distro(toolkit_id: str, distro_id: str) -> list[str]:
    """Return the package list for a toolkit ID and normalized distro ID."""
    spec = next((item for item in TOOLKIT_CATALOG if item["id"] == toolkit_id), None)
    if spec is None:
        raise ValueError(f"Unknown toolkit: {toolkit_id}")

    pkg_mgr = "dnf" if distro_id in ("centos_stream9", "fedora42") else "apt"
    pkgs = list(spec.get(pkg_mgr, []))

    if pkg_mgr == "apt":
        overrides = spec.get(f"{distro_id.rstrip('0123456789')}_override_apt") or spec.get(
            f"{distro_id}_override_apt"
        )
        if isinstance(overrides, dict):
            pkgs = [overrides.get(p, p) for p in pkgs]
        if distro_id == "kali":
            pkgs.extend(spec.get("kali_extra_apt", []))

    return pkgs


async def _query_installed_packages(
    pkg_mgr: str,
    run_cmd: CommandRunner,
) -> set[str]:
    """Query all installed package names in a single batch subprocess call."""
    installed: set[str] = set()
    if pkg_mgr == "apt":
        rc, out, _ = await run_cmd(["dpkg-query", "-W", "-f=${Package}\t${Status}\n"])
        if rc == 0 and out:
            for line in out.splitlines():
                if "\t" not in line:
                    continue
                name, status = line.split("\t", 1)
                if "install ok installed" in status:
                    installed.add(name.strip())
        return installed

    rc, out, _ = await run_cmd(["rpm", "-qa", "--qf", "%{NAME}\n"])
    if rc == 0 and out:
        for line in out.splitlines():
            name = line.strip()
            if name:
                installed.add(name)
    if "curl" not in installed:
        if "curl-minimal" in installed:
            installed.add("curl")
        else:
            prov_rc, _, _ = await run_cmd(["rpm", "-q", "--whatprovides", "curl"])
            if prov_rc == 0:
                installed.add("curl")
    return installed


async def _is_package_installed(
    pkg: str,
    pkg_mgr: str,
    run_cmd: CommandRunner,
    installed_set: set[str],
) -> bool:
    if pkg in installed_set:
        return True
    if installed_set:
        return False
    # Fallback for single-package mocks when batch dpkg-query returned nothing
    if pkg_mgr == "apt":
        rc, out, _ = await run_cmd(["dpkg-query", "-W", "-f=${Status}", pkg])
        return rc == 0 and "install ok installed" in out
    if pkg == "curl":
        rc, _, _ = await run_cmd(["rpm", "-q", "--whatprovides", "curl"])
        return rc == 0
    rc, _, _ = await run_cmd(["rpm", "-q", pkg])
    return rc == 0


async def get_package_catalog(
    distro_id: str | None = None,
    run_cmd: CommandRunner = _default_run_cmd,
    os_release_path: Path = Path("/etc/os-release"),
) -> dict[str, Any]:
    """Return all modular toolkits and their installation status on the current guest."""
    info = detect_os_release(os_release_path)
    resolved_distro = distro_id or info["distro_id"]
    pkg_mgr = "dnf" if resolved_distro in ("centos_stream9", "fedora42") else "apt"

    installed_set: set[str] = set()
    check_live = os.name == "posix" or run_cmd is not _default_run_cmd
    if check_live:
        installed_set = await _query_installed_packages(pkg_mgr, run_cmd)

    toolkits_out: list[dict[str, Any]] = []
    for spec in TOOLKIT_CATALOG:
        tid = str(spec["id"])
        pkgs = resolve_packages_for_distro(tid, resolved_distro)
        missing: list[str] = []
        if check_live:
            for p in pkgs:
                if not await _is_package_installed(p, pkg_mgr, run_cmd, installed_set):
                    missing.append(p)
        else:
            missing = list(pkgs)

        toolkits_out.append(
            {
                "id": tid,
                "name": spec["name"],
                "installed": len(missing) == 0,
                "packages": pkgs,
                "missing_packages": missing,
            }
        )

    return {
        "distro": resolved_distro,
        "pkg_manager": pkg_mgr,
        "toolkits": toolkits_out,
    }


async def _post_install_wireshark_setup(run_cmd: CommandRunner) -> None:
    """Grant non-root dumpcap/wireshark capture permissions to user `ntsc`."""
    if os.name != "posix" and run_cmd is _default_run_cmd:
        return
    await run_cmd(["groupadd", "-f", "wireshark"])
    await run_cmd(["usermod", "-aG", "wireshark", "ntsc"])
    dumpcap = shutil.which("dumpcap") or "/usr/bin/dumpcap"
    if os.name != "posix" or Path(dumpcap).exists():
        await run_cmd(["chgrp", "wireshark", dumpcap])
        await run_cmd(["chmod", "750", dumpcap])
        await run_cmd(["setcap", "cap_net_raw,cap_net_admin=eip", dumpcap])


async def _post_install_desktop_setup(
    run_cmd: CommandRunner,
    cfg: RuntimeConfig | None = None,
) -> None:
    """Configure non-root dumpcap, disable xrdp boot autostart, and seed VNC/RDP passwords."""
    if os.name != "posix" and run_cmd is _default_run_cmd:
        return

    await _post_install_wireshark_setup(run_cmd)
    await run_cmd(["systemctl", "disable", "xrdp"])
    await run_cmd(["systemctl", "disable", "xrdp-sesman"])
    if cfg is not None:
        await configure_desktop_credentials(cfg, run_cmd=run_cmd)


async def install_toolkits(
    toolkit_ids: list[str],
    distro_id: str | None = None,
    run_cmd: CommandRunner = _default_run_cmd,
    os_release_path: Path = Path("/etc/os-release"),
    cfg: RuntimeConfig | None = None,
) -> dict[str, Any]:
    """Install requested modular toolkits using apt or dnf with per-package fallback."""
    if not toolkit_ids:
        raise ValueError("At least one toolkit ID is required")

    async with _INSTALL_LOCK:
        return await _install_toolkits_locked(
            toolkit_ids=toolkit_ids,
            distro_id=distro_id,
            run_cmd=run_cmd,
            os_release_path=os_release_path,
            cfg=cfg,
        )


async def _install_toolkits_locked(
    *,
    toolkit_ids: list[str],
    distro_id: str | None,
    run_cmd: CommandRunner,
    os_release_path: Path,
    cfg: RuntimeConfig | None,
) -> dict[str, Any]:
    info = detect_os_release(os_release_path)
    resolved_distro = distro_id or info["distro_id"]
    pkg_mgr = "dnf" if resolved_distro in ("centos_stream9", "fedora42") else "apt"

    requested_pkgs: list[str] = []
    for tid in toolkit_ids:
        for pkg in resolve_packages_for_distro(tid, resolved_distro):
            if pkg not in requested_pkgs:
                requested_pkgs.append(pkg)

    logs: list[str] = []
    installed: list[str] = []
    skipped: list[str] = []

    if pkg_mgr == "apt":
        env_prefix = ["env", "DEBIAN_FRONTEND=noninteractive"]
        dpkg_opts = [
            "-o",
            "Dpkg::Options::=--force-confdef",
            "-o",
            "Dpkg::Options::=--force-confold",
        ]
        rc_upd, out_upd, err_upd = await run_cmd([*env_prefix, "apt-get", "update"])
        logs.append(f"$ apt-get update (rc={rc_upd})\n{out_upd}{err_upd}".strip())

        if "desktop" in toolkit_ids or "packet_sec" in toolkit_ids:
            await run_cmd(
                [
                    "sh",
                    "-c",
                    'echo "wireshark-common wireshark-common/install-setuid boolean true" | debconf-set-selections',
                ]
            )

        rc_inst, out_inst, err_inst = await run_cmd(
            [
                *env_prefix,
                "apt-get",
                "install",
                "-y",
                "--no-install-recommends",
                *dpkg_opts,
                *requested_pkgs,
            ]
        )
        logs.append(f"$ apt-get install (rc={rc_inst})\n{out_inst}{err_inst}".strip())
        if rc_inst == 0:
            installed.extend(requested_pkgs)
        else:
            for pkg in requested_pkgs:
                rc_one, o1, e1 = await run_cmd(
                    [
                        *env_prefix,
                        "apt-get",
                        "install",
                        "-y",
                        "--no-install-recommends",
                        *dpkg_opts,
                        pkg,
                    ]
                )
                if rc_one == 0:
                    installed.append(pkg)
                else:
                    skipped.append(pkg)
                    logs.append(f"[skip] {pkg}: {(e1 or o1).strip()}")
    else:
        if resolved_distro == "centos_stream9":
            await run_cmd(["dnf", "config-manager", "--set-enabled", "crb"])
            await run_cmd(["dnf", "install", "-y", "epel-release"])
        rc_upd, out_upd, err_upd = await run_cmd(["dnf", "makecache"])
        logs.append(f"$ dnf makecache (rc={rc_upd})\n{out_upd}{err_upd}".strip())

        rc_inst, out_inst, err_inst = await run_cmd(
            ["dnf", "install", "-y", "--allowerasing", "--skip-broken", *requested_pkgs]
        )
        logs.append(f"$ dnf install (rc={rc_inst})\n{out_inst}{err_inst}".strip())
        if rc_inst != 0:
            for pkg in requested_pkgs:
                rc_one, o1, e1 = await run_cmd(["dnf", "install", "-y", "--allowerasing", pkg])
                if rc_one == 0:
                    installed.append(pkg)
                else:
                    skipped.append(pkg)
                    logs.append(f"[skip] {pkg}: {(e1 or o1).strip()}")
        else:
            post_installed = await _query_installed_packages("dnf", run_cmd)
            if post_installed:
                for pkg in requested_pkgs:
                    if pkg in post_installed:
                        installed.append(pkg)
                    else:
                        skipped.append(pkg)
                        logs.append(f"[skip] {pkg}: omitted by --skip-broken")
            else:
                installed.extend(requested_pkgs)

    if "desktop" in toolkit_ids:
        await _post_install_desktop_setup(run_cmd, cfg=cfg)
    elif "packet_sec" in toolkit_ids:
        await _post_install_wireshark_setup(run_cmd)

    exit_code = 0 if installed and not skipped else (0 if installed and len(skipped) < len(requested_pkgs) else 1)
    return {
        "exit_code": exit_code,
        "installed": installed,
        "skipped": skipped,
        "log": "\n".join(part for part in logs if part),
    }
