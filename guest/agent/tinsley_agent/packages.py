"""Cross-distro modular toolkit catalog and package installer for tinsley-agent."""

from __future__ import annotations

import asyncio
import os
import re
import shutil
import weakref
from pathlib import Path
from typing import Any, Awaitable, Callable

from .bootstrap import configure_desktop_credentials
from .config import RuntimeConfig, detect_os_release

CommandRunner = Callable[[list[str]], Awaitable[tuple[int, str, str]]]
_INSTALL_LOCKS: weakref.WeakKeyDictionary[asyncio.AbstractEventLoop, asyncio.Lock] = (
    weakref.WeakKeyDictionary()
)


def _get_install_lock() -> asyncio.Lock:
    loop = asyncio.get_running_loop()
    lock = _INSTALL_LOCKS.get(loop)
    if lock is None:
        lock = asyncio.Lock()
        _INSTALL_LOCKS[loop] = lock
    return lock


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


PACKAGE_NAME_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9.+_-]{0,127}$")
_MAX_CUSTOM_PACKAGES = 128
_WIRESHARK_PACKAGES = frozenset({"wireshark", "tshark", "wireshark-cli"})
_CUSTOM_DE_PACKAGES = frozenset(
    {
        "gnome-core",
        "gnome-shell",
        "gnome-session",
        "kali-desktop-gnome",
        "kali-desktop-xfce",
        "kali-desktop-kde",
        "kde-plasma-desktop",
        "plasma-desktop",
        "mate-desktop-environment",
        "mate-desktop-environment-core",
        "mate-desktop",
        "mate-session-manager",
        "lxqt",
        "lxqt-core",
        "lxqt-session",
        "xfce4",
        "xfce4-session",
    }
)
_DE_BRIDGE_APT = [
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
_DE_BRIDGE_DNF = [
    "dbus-x11",
    "adwaita-icon-theme",
    "hicolor-icon-theme",
    "librsvg2",
    "xdg-utils",
    "xdg-user-dirs",
    "dejavu-sans-fonts",
    "tigervnc-server-minimal",
    "xorg-x11-xauth",
    "xrdp",
    "xorgxrdp",
    "novnc",
    "python3-websockify",
    "google-noto-sans-cjk-ttc-fonts",
]


def validate_package_name(raw: str) -> str:
    """Validate a single apt/dnf package name against strict safe characters."""
    if not isinstance(raw, str):
        raise ValueError("Package name must be a string")
    pkg = raw.strip()
    if not pkg or not PACKAGE_NAME_RE.fullmatch(pkg):
        raise ValueError(f"Invalid package name: {raw!r}")
    return pkg


def validate_package_list(
    raw_pkgs: list[str],
    *,
    max_count: int = _MAX_CUSTOM_PACKAGES,
) -> list[str]:
    """Validate and deduplicate a list of custom package names."""
    out: list[str] = []
    seen: set[str] = set()
    for raw in raw_pkgs:
        name = validate_package_name(raw)
        if name not in seen:
            seen.add(name)
            out.append(name)
    if len(out) > max_count:
        raise ValueError(f"Too many packages requested (max {max_count})")
    return out


def _has_apt_package_lists(lists_dir: Path = Path("/var/lib/apt/lists")) -> bool:
    if not lists_dir.is_dir():
        return False
    try:
        return any(
            p.is_file() and (p.name.endswith("_Packages") or p.name.endswith("_Packages.lz4"))
            for p in lists_dir.iterdir()
        )
    except OSError:
        return False


def _parse_apt_search_output(raw: str) -> list[tuple[str, str]]:
    out: list[tuple[str, str]] = []
    for line in raw.splitlines():
        if " - " not in line:
            continue
        name, summary = line.split(" - ", 1)
        pkg = name.strip()
        if not pkg or not PACKAGE_NAME_RE.fullmatch(pkg):
            continue
        out.append((pkg, summary.strip()))
    return out


def _parse_dnf_search_output(raw: str) -> list[tuple[str, str]]:
    out: list[tuple[str, str]] = []
    seen: set[str] = set()
    for line in raw.splitlines():
        s = line.strip()
        if not s or s.startswith("=") or " : " not in s:
            continue
        left, summary = s.split(" : ", 1)
        pkg = left.strip()
        if "." in pkg:
            base, arch = pkg.rsplit(".", 1)
            if arch in ("x86_64", "noarch", "i686", "aarch64"):
                pkg = base
        if not pkg or not PACKAGE_NAME_RE.fullmatch(pkg) or pkg in seen:
            continue
        seen.add(pkg)
        out.append((pkg, summary.strip()))
    return out


async def search_packages(
    query: str,
    *,
    limit: int = 25,
    distro_id: str | None = None,
    run_cmd: CommandRunner = _default_run_cmd,
    os_release_path: Path = Path("/etc/os-release"),
) -> dict[str, Any]:
    """Search apt/dnf repositories safely without a shell and cross-check installed status."""
    if not isinstance(query, str):
        raise ValueError("Search query must be a string")
    q = query.strip()
    if (
        not q
        or len(q) > 64
        or any(ord(ch) < 32 or ord(ch) == 127 for ch in q)
    ):
        raise ValueError("Search query must be 1..=64 printable characters")
    clamped_limit = max(1, min(50, int(limit)))

    info = detect_os_release(os_release_path)
    resolved_distro = distro_id or info["distro_id"]
    pkg_mgr = "dnf" if resolved_distro in ("centos_stream9", "fedora42") else "apt"

    parsed: list[tuple[str, str]] = []
    if pkg_mgr == "apt":
        if (
            os.name == "posix"
            and run_cmd is _default_run_cmd
            and not _has_apt_package_lists()
        ):
            async with _get_install_lock():
                if not _has_apt_package_lists():
                    await run_cmd(["env", "DEBIAN_FRONTEND=noninteractive", "apt-get", "update"])
        rc, out, _ = await run_cmd(["apt-cache", "search", "--", q])
        if rc == 0 and out:
            parsed = _parse_apt_search_output(out)
        elif (
            not parsed
            and os.name == "posix"
            and run_cmd is _default_run_cmd
            and not _has_apt_package_lists()
        ):
            async with _get_install_lock():
                if not _has_apt_package_lists():
                    await run_cmd(["env", "DEBIAN_FRONTEND=noninteractive", "apt-get", "update"])
            rc2, out2, _ = await run_cmd(["apt-cache", "search", "--", q])
            if rc2 == 0 and out2:
                parsed = _parse_apt_search_output(out2)
    else:
        rc, out, _ = await run_cmd(["dnf", "search", "-q", "--", q])
        if rc == 0 and out:
            parsed = _parse_dnf_search_output(out)

    q_lower = q.lower()
    parsed.sort(
        key=lambda item: (
            0 if item[0].lower() == q_lower else (1 if item[0].lower().startswith(q_lower) else 2),
            len(item[0]),
            item[0].lower(),
        )
    )
    trimmed = parsed[:clamped_limit]

    installed_set: set[str] = set()
    if trimmed and (os.name == "posix" or run_cmd is not _default_run_cmd):
        installed_set = await _query_installed_packages(pkg_mgr, run_cmd)

    return {
        "distro": resolved_distro,
        "pkg_manager": pkg_mgr,
        "query": q,
        "results": [
            {
                "name": name,
                "summary": summary,
                "installed": name in installed_set,
            }
            for name, summary in trimmed
        ],
    }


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
        "name": "Desktop Environment (XFCE + Themes + Wireshark)",
        "apt": [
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
            "firefox-esr",
            "fonts-dejavu-core",
            "fonts-wqy-microhei",
        ],
        "debian_extra_apt": [
            "desktop-base",
            "tango-icon-theme",
            "elementary-xfce-icon-theme",
            "greybird-gtk-theme",
        ],
        "ubuntu_extra_apt": [
            "ubuntu-wallpapers",
            "yaru-theme-icon",
            "yaru-theme-gtk",
            "tango-icon-theme",
        ],
        "kali_extra_apt": [
            "kali-themes",
            "kali-themes-common",
            "papirus-icon-theme",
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
            "adwaita-icon-theme",
            "hicolor-icon-theme",
            "librsvg2",
            "xfce4-artwork",
            "desktop-backgrounds-compat",
            "xdg-utils",
            "xdg-user-dirs",
            "dbus-x11",
            "tigervnc-server-minimal",
            "xorg-x11-xauth",
            "xrdp",
            "xorgxrdp",
            "novnc",
            "python3-websockify",
            "wireshark",
            "firefox",
            "dejavu-sans-fonts",
            "google-noto-sans-cjk-ttc-fonts",
        ],
        "fedora_override_dnf": {
            "google-noto-sans-cjk-ttc-fonts": "google-noto-sans-cjk-vf-fonts",
        },
        "fedora_extra_dnf": [
            "fedora-backgrounds",
        ],
        "centos_stream_extra_dnf": [
            "xorg-x11-server-Xorg",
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
        extras = spec.get(f"{distro_id.rstrip('0123456789')}_extra_apt") or spec.get(
            f"{distro_id}_extra_apt"
        )
        if isinstance(extras, list):
            for p in extras:
                if p not in pkgs:
                    pkgs.append(p)
    else:
        overrides = spec.get(f"{distro_id.rstrip('0123456789')}_override_dnf") or spec.get(
            f"{distro_id}_override_dnf"
        )
        if isinstance(overrides, dict):
            pkgs = [overrides.get(p, p) for p in pkgs]
        extras = spec.get(f"{distro_id.rstrip('0123456789')}_extra_dnf") or spec.get(
            f"{distro_id}_extra_dnf"
        )
        if isinstance(extras, list):
            for p in extras:
                if p not in pkgs:
                    pkgs.append(p)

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


async def _post_install_wireshark_setup(
    run_cmd: CommandRunner,
    username: str = "tinsley",
) -> None:
    """Grant non-root dumpcap/wireshark capture permissions to the guest user."""
    if os.name != "posix" and run_cmd is _default_run_cmd:
        return
    target_user = (username or "tinsley").strip() or "tinsley"
    await run_cmd(["groupadd", "-f", "wireshark"])
    await run_cmd(["usermod", "-aG", "wireshark", target_user])
    dumpcap = shutil.which("dumpcap") or "/usr/bin/dumpcap"
    if os.name != "posix" or Path(dumpcap).exists():
        await run_cmd(["chgrp", "wireshark", dumpcap])
        await run_cmd(["chmod", "750", dumpcap])
        await run_cmd(["setcap", "cap_net_raw,cap_net_admin=eip", dumpcap])


async def _post_install_desktop_setup(
    run_cmd: CommandRunner,
    cfg: RuntimeConfig | None = None,
    distro_id: str = "debian13",
) -> None:
    """Configure non-root dumpcap, disable xrdp boot autostart, refresh icon caches, and seed defaults."""
    if os.name != "posix" and run_cmd is _default_run_cmd:
        return

    user = (cfg.guest_username if cfg is not None else "tinsley") or "tinsley"
    await _post_install_wireshark_setup(run_cmd, username=user)
    await run_cmd(["systemctl", "disable", "xrdp"])
    await run_cmd(["systemctl", "disable", "xrdp-sesman"])
    if os.name == "posix":
        await run_cmd(
            [
                "sh",
                "-c",
                "for LQ in /usr/lib/*/gdk-pixbuf-2.0/gdk-pixbuf-query-loaders; do "
                '[ -x "$LQ" ] && "$LQ" --update-cache >/dev/null 2>&1 || true; done; '
                "if command -v gtk-update-icon-cache >/dev/null 2>&1; then "
                'for D in /usr/share/icons/*; do [ -f "$D/index.theme" ] && '
                'gtk-update-icon-cache -f -t "$D" >/dev/null 2>&1 || true; done; fi',
            ]
        )
    if cfg is not None:
        await configure_desktop_credentials(cfg, run_cmd=run_cmd)
        if os.name == "posix":
            from .desktop import ensure_desktop_defaults

            ensure_desktop_defaults(cfg.home_root, user, distro_id)


async def install_toolkits(
    toolkit_ids: list[str] | None = None,
    *,
    packages: list[str] | None = None,
    distro_id: str | None = None,
    run_cmd: CommandRunner = _default_run_cmd,
    os_release_path: Path = Path("/etc/os-release"),
    cfg: RuntimeConfig | None = None,
) -> dict[str, Any]:
    """Install requested toolkits and/or custom packages using apt or dnf with fallback."""
    kits = list(toolkit_ids or [])
    custom_pkgs = validate_package_list(list(packages or []))
    if not kits and not custom_pkgs:
        raise ValueError("At least one toolkit ID or package name is required")

    async with _get_install_lock():
        return await _install_toolkits_locked(
            toolkit_ids=kits,
            custom_packages=custom_pkgs,
            distro_id=distro_id,
            run_cmd=run_cmd,
            os_release_path=os_release_path,
            cfg=cfg,
        )


async def _install_toolkits_locked(
    *,
    toolkit_ids: list[str],
    custom_packages: list[str],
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
    for pkg in custom_packages:
        if pkg not in requested_pkgs:
            requested_pkgs.append(pkg)

    has_custom_de = any(p in _CUSTOM_DE_PACKAGES for p in custom_packages)
    setup_desktop = "desktop" in toolkit_ids or has_custom_de
    if has_custom_de and "desktop" not in toolkit_ids:
        if pkg_mgr == "dnf":
            bridge = list(_DE_BRIDGE_DNF)
            if resolved_distro == "fedora42":
                bridge = [
                    "google-noto-sans-cjk-vf-fonts"
                    if bp == "google-noto-sans-cjk-ttc-fonts"
                    else bp
                    for bp in bridge
                ]
            elif resolved_distro == "centos_stream9":
                bridge.append("xorg-x11-server-Xorg")
        else:
            bridge = list(_DE_BRIDGE_APT)
        for bp in bridge:
            if bp not in requested_pkgs:
                requested_pkgs.append(bp)

    needs_wireshark = (
        "desktop" in toolkit_ids
        or "packet_sec" in toolkit_ids
        or any(p in _WIRESHARK_PACKAGES for p in requested_pkgs)
    )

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

        if needs_wireshark:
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
                "--",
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
                        "--",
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
            ["dnf", "install", "-y", "--allowerasing", "--skip-broken", "--", *requested_pkgs]
        )
        logs.append(f"$ dnf install (rc={rc_inst})\n{out_inst}{err_inst}".strip())
        if rc_inst != 0:
            for pkg in requested_pkgs:
                rc_one, o1, e1 = await run_cmd(
                    ["dnf", "install", "-y", "--allowerasing", "--", pkg]
                )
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

    guest_user = (cfg.guest_username if cfg is not None else "tinsley") or "tinsley"
    if setup_desktop:
        await _post_install_desktop_setup(run_cmd, cfg=cfg, distro_id=resolved_distro)
    elif needs_wireshark:
        await _post_install_wireshark_setup(run_cmd, username=guest_user)

    exit_code = 0 if installed and not skipped else (0 if installed and len(skipped) < len(requested_pkgs) else 1)
    return {
        "exit_code": exit_code,
        "installed": installed,
        "skipped": skipped,
        "log": "\n".join(part for part in logs if part),
    }
