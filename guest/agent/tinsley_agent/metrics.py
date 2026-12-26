"""System metrics and listening port discovery for /v1/healthz."""

from __future__ import annotations

import ipaddress
import os
import shutil
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

INTERNAL_EXCLUDED_PORTS = frozenset({7700, 5901})
INODE_CACHE_TTL_SEC = 15.0
IFACE_CACHE_TTL_SEC = 30.0
DISK_CACHE_TTL_SEC = 10.0


@dataclass
class CpuSample:
    """Snapshot of /proc/stat CPU jiffies."""

    idle: int
    total: int


def detect_primary_interface(
    sys_net_root: Path = Path("/sys/class/net"),
    proc_root: Path = Path("/proc"),
) -> str:
    """Return default-route NIC if found in /proc/net/route, else eth0, else first non-loopback NIC."""
    route_file = proc_root / "net" / "route"
    if route_file.is_file():
        try:
            for line in route_file.read_text(encoding="utf-8", errors="replace").splitlines()[1:]:
                cols = line.split()
                if len(cols) >= 2 and cols[1] == "00000000" and cols[0] != "lo":
                    if not sys_net_root.is_dir() or (sys_net_root / cols[0]).is_dir():
                        return cols[0]
        except OSError:
            pass
    if (sys_net_root / "eth0").is_dir():
        return "eth0"
    if sys_net_root.is_dir():
        try:
            candidates = sorted(
                p.name for p in sys_net_root.iterdir() if p.is_dir() and p.name != "lo"
            )
            if candidates:
                return candidates[0]
        except OSError:
            pass
    return "eth0"


class MetricsCollector:
    """Collects CPU, RAM, disk, network counters, and listening sockets."""

    def __init__(
        self,
        proc_root: Path = Path("/proc"),
        sys_net_root: Path = Path("/sys/class/net"),
        home_root: Path = Path("/home/tinsley"),
    ) -> None:
        self.proc_root = proc_root
        self.sys_net_root = sys_net_root
        self.home_root = home_root
        self._start_monotonic = time.monotonic()
        self._last_cpu: CpuSample | None = None
        self._cached_listen_inodes: frozenset[str] = frozenset()
        self._cached_inode_to_proc: dict[str, tuple[int, str]] = {}
        self._inode_cache_ts: float = 0.0
        self._cached_iface: tuple[float, str] | None = None
        self._cached_disk: tuple[float, dict[str, int]] | None = None

    def uptime_sec(self) -> int:
        return int(time.monotonic() - self._start_monotonic)

    def read_cpu_percent(self) -> float:
        stat_file = self.proc_root / "stat"
        if not stat_file.is_file():
            return 0.0
        for line in stat_file.read_text(encoding="utf-8", errors="replace").splitlines():
            if line.startswith("cpu "):
                parts = line.split()
                values = [int(x) for x in parts[1:] if x.isdigit()]
                if len(values) < 4:
                    return 0.0
                idle = values[3] + (values[4] if len(values) > 4 else 0)
                total = sum(values)
                sample = CpuSample(idle=idle, total=total)
                if self._last_cpu is None:
                    self._last_cpu = sample
                    return 0.0
                delta_total = sample.total - self._last_cpu.total
                delta_idle = sample.idle - self._last_cpu.idle
                self._last_cpu = sample
                if delta_total <= 0:
                    return 0.0
                return round(((delta_total - delta_idle) / delta_total) * 100.0, 2)
        return 0.0

    def read_memory(self) -> dict[str, Any]:
        meminfo = self.proc_root / "meminfo"
        if not meminfo.is_file():
            return {"total_bytes": 0, "used_bytes": 0, "percent": 0.0}
        kv: dict[str, int] = {}
        for line in meminfo.read_text(encoding="utf-8", errors="replace").splitlines():
            if ":" not in line:
                continue
            key, rest = line.split(":", 1)
            num_str = rest.strip().split(" ")[0]
            if num_str.isdigit():
                kv[key] = int(num_str) * 1024
        total = kv.get("MemTotal", 0)
        avail = kv.get("MemAvailable", kv.get("MemFree", 0))
        used = max(0, total - avail)
        pct = round((used / total) * 100.0, 2) if total > 0 else 0.0
        return {"total_bytes": total, "used_bytes": used, "percent": pct}

    def read_disk(self, force: bool = False) -> dict[str, int]:
        now = time.monotonic()
        if not force and self._cached_disk is not None:
            cached_ts, cached_val = self._cached_disk
            if (now - cached_ts) < DISK_CACHE_TTL_SEC:
                return dict(cached_val)
        root_target = Path("/") if os.name == "posix" else Path.cwd()
        home_target = self.home_root if self.home_root.exists() else root_target
        root_usage = shutil.disk_usage(root_target)
        home_usage = shutil.disk_usage(home_target)
        res = {
            "root_total_bytes": root_usage.total,
            "root_used_bytes": root_usage.used,
            "home_total_bytes": home_usage.total,
            "home_used_bytes": home_usage.used,
        }
        self._cached_disk = (now, res)
        return dict(res)

    def read_net_counters(self, interface: str | None = None) -> dict[str, Any]:
        if interface is not None:
            iface = interface
        else:
            now = time.monotonic()
            if self._cached_iface is not None and (now - self._cached_iface[0]) < IFACE_CACHE_TTL_SEC:
                iface = self._cached_iface[1]
            else:
                iface = detect_primary_interface(self.sys_net_root, self.proc_root)
                self._cached_iface = (now, iface)
        stats_dir = self.sys_net_root / iface / "statistics"
        rx_path = stats_dir / "rx_bytes"
        tx_path = stats_dir / "tx_bytes"
        rx_bytes = 0
        tx_bytes = 0
        try:
            if rx_path.is_file():
                rx_bytes = int(rx_path.read_text(encoding="utf-8", errors="replace").strip() or "0")
            if tx_path.is_file():
                tx_bytes = int(tx_path.read_text(encoding="utf-8", errors="replace").strip() or "0")
        except (OSError, ValueError):
            pass
        return {"interface": iface, "rx_bytes": rx_bytes, "tx_bytes": tx_bytes}

    def discover_listening_ports(
        self,
        excluded_ports: frozenset[int] = INTERNAL_EXCLUDED_PORTS,
    ) -> list[dict[str, Any]]:
        """Parse /proc/net/{tcp,tcp6,udp,udp6} and map inodes to process names lazily."""
        raw_entries: list[tuple[str, str, int, str]] = []
        seen: set[tuple[str, str, int]] = set()

        specs = [
            ("tcp", self.proc_root / "net" / "tcp", False, "0A"),
            ("tcp", self.proc_root / "net" / "tcp6", True, "0A"),
            ("udp", self.proc_root / "net" / "udp", False, "07"),
            ("udp", self.proc_root / "net" / "udp6", True, "07"),
        ]

        for proto, path, is_v6, listen_state in specs:
            if not path.is_file():
                continue
            lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
            for line in lines[1:]:
                cols = line.split()
                if len(cols) < 10:
                    continue
                local_hex = cols[1]
                state = cols[3].upper()
                inode = cols[9]
                if state != listen_state:
                    continue
                addr, port = _decode_proc_addr(local_hex, is_v6=is_v6)
                if port <= 0 or port in excluded_ports:
                    continue
                key = (proto, addr, port)
                if key in seen:
                    continue
                seen.add(key)
                raw_entries.append((proto, addr, port, inode))

        target_inodes = frozenset(inode for _, _, _, inode in raw_entries if inode and inode != "0")
        if not target_inodes:
            self._cached_listen_inodes = frozenset()
            self._cached_inode_to_proc = {}
            self._inode_cache_ts = time.monotonic()
            inode_to_proc: dict[str, tuple[int, str]] = {}
        else:
            now = time.monotonic()
            cache_valid = (
                target_inodes == self._cached_listen_inodes
                and (now - self._inode_cache_ts) < INODE_CACHE_TTL_SEC
            )
            if cache_valid:
                inode_to_proc = self._cached_inode_to_proc
            else:
                inode_to_proc = _map_socket_inodes(self.proc_root, target_inodes=target_inodes)
                self._cached_listen_inodes = target_inodes
                self._cached_inode_to_proc = inode_to_proc
                self._inode_cache_ts = now

        results: list[dict[str, Any]] = []
        for proto, addr, port, inode in raw_entries:
            pid, proc_name = inode_to_proc.get(inode, (None, None))
            results.append(
                {
                    "protocol": proto,
                    "bind_addr": addr,
                    "port": port,
                    "pid": pid,
                    "process": proc_name,
                }
            )

        results.sort(key=lambda item: (item["port"], item["protocol"], item["bind_addr"]))
        return results


def _decode_proc_addr(hex_addr_port: str, is_v6: bool) -> tuple[str, int]:
    """Decode Linux /proc/net/* hex IP:PORT representation."""
    if ":" not in hex_addr_port:
        return "0.0.0.0", 0
    hex_ip, hex_port = hex_addr_port.split(":", 1)
    port = int(hex_port, 16)
    if not is_v6:
        raw_int = int(hex_ip, 16)
        # /proc/net/tcp stores IPv4 in host byte order (little-endian on x86_64)
        ip_bytes = raw_int.to_bytes(4, byteorder="little")
        return str(ipaddress.IPv4Address(ip_bytes)), port

    # /proc/net/tcp6 stores 4 little-endian 32-bit words
    if len(hex_ip) != 32:
        return "::", port
    words = [int(hex_ip[i : i + 8], 16).to_bytes(4, byteorder="little") for i in range(0, 32, 8)]
    ip_bytes = b"".join(words)
    addr = ipaddress.IPv6Address(ip_bytes)
    if addr.ipv4_mapped:
        return str(addr.ipv4_mapped), port
    return str(addr), port


def _map_socket_inodes(
    proc_root: Path,
    target_inodes: frozenset[str] | None = None,
) -> dict[str, tuple[int, str]]:
    """Map socket inode strings to (pid, comm) using /proc/<pid>/fd with optional target filtering and early exit."""
    mapping: dict[str, tuple[int, str]] = {}
    if not proc_root.is_dir():
        return mapping
    if target_inodes is not None and not target_inodes:
        return mapping
    target_count = len(target_inodes) if target_inodes is not None else None
    try:
        entries = sorted(
            (e for e in proc_root.iterdir() if e.name.isdigit()),
            key=lambda e: int(e.name),
        )
    except OSError:
        return mapping
    for entry in entries:
        pid = int(entry.name)
        comm_path = entry / "comm"
        fd_dir = entry / "fd"
        try:
            if not fd_dir.is_dir():
                continue
            comm: str | None = None
            for fd in fd_dir.iterdir():
                try:
                    target = os.readlink(fd)
                except OSError:
                    continue
                if target.startswith("socket:[") and target.endswith("]"):
                    inode = target[8:-1]
                    if target_inodes is not None and inode not in target_inodes:
                        continue
                    if comm is None:
                        comm = (
                            comm_path.read_text(encoding="utf-8", errors="replace").strip()
                            if comm_path.is_file()
                            else "unknown"
                        )
                    mapping[inode] = (pid, comm)
                    if target_count is not None and len(mapping) >= target_count:
                        return mapping
        except OSError:
            continue
    return mapping
