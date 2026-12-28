"""Edge packet capture manager using tcpdump (.pcapng)."""

from __future__ import annotations

import asyncio
import os
import re
import shlex
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Awaitable, Callable

from .files import chown_guest
from .metrics import detect_primary_interface

SAFE_NAME_RE = re.compile(r"[^A-Za-z0-9_-]+")
SAFE_IFACE_RE = re.compile(r"^[a-zA-Z0-9._:-]{1,32}$")


@dataclass
class CaptureSession:
    """Active packet capture process metadata."""

    name: str
    file_path: Path
    interface: str
    started_at: float
    process: Any


ProcessFactory = Callable[[list[str]], Awaitable[Any]]


async def _default_spawn(cmd: list[str]) -> asyncio.subprocess.Process:
    return await asyncio.create_subprocess_exec(
        *cmd,
        stdout=asyncio.subprocess.DEVNULL,
        stderr=asyncio.subprocess.PIPE,
    )


def _validate_interface(interface: str) -> str:
    iface = interface.strip()
    if not iface or iface.startswith("-") or not SAFE_IFACE_RE.fullmatch(iface):
        raise ValueError(f"Invalid network interface name: {interface!r}")
    return iface


def _validate_bpf_filter(bpf_filter: str | None) -> list[str]:
    if not bpf_filter or not bpf_filter.strip():
        return []
    tokens = shlex.split(bpf_filter.strip())
    for tok in tokens:
        if tok.startswith("-"):
            raise ValueError(f"Invalid BPF filter token (flag not allowed): {tok!r}")
    return tokens


class CaptureManager:
    """Manages tcpdump -i <iface> -U -Z <guest_user> -w <home>/captures/<name>.pcapng."""

    def __init__(
        self,
        captures_dir: Path,
        spawn_fn: ProcessFactory = _default_spawn,
        sys_net_root: Path = Path("/sys/class/net"),
        guest_username: str = "tinsley",
    ) -> None:
        self.captures_dir = captures_dir
        self._spawn_fn = spawn_fn
        self._sys_net_root = sys_net_root
        self._guest_username = (guest_username or "tinsley").strip() or "tinsley"
        self._lock: asyncio.Lock | None = None
        self._active: CaptureSession | None = None

    def _get_lock(self) -> asyncio.Lock:
        if self._lock is None:
            self._lock = asyncio.Lock()
        return self._lock

    def status(self) -> dict[str, Any]:
        if self._active is None:
            return {"active": False, "file_path": None}
        if self._active.process.returncode is not None:
            self._active = None
            return {"active": False, "file_path": None}
        return {
            "active": True,
            "name": self._active.name,
            "interface": self._active.interface,
            "file_path": str(self._active.file_path),
        }

    async def start(
        self,
        name: str | None = None,
        interface: str | None = None,
        bpf_filter: str | None = None,
    ) -> dict[str, Any]:
        async with self._get_lock():
            if self._active is not None and self._active.process.returncode is None:
                raise RuntimeError("A packet capture is already active")
            self._active = None

            if interface is None or interface.strip().lower() in ("", "auto"):
                resolved_iface = detect_primary_interface(self._sys_net_root)
            else:
                resolved_iface = _validate_interface(interface)

            filter_tokens = _validate_bpf_filter(bpf_filter)

            self.captures_dir.mkdir(parents=True, exist_ok=True)
            chown_guest(self.captures_dir, self._guest_username)
            raw_name = (name or f"capture-{int(time.time())}").strip()
            for suffix in (".pcapng", ".pcap"):
                if raw_name.lower().endswith(suffix):
                    raw_name = raw_name[: -len(suffix)]
                    break
            safe_name = SAFE_NAME_RE.sub("-", raw_name).strip("-") or f"capture-{int(time.time())}"
            out_file = self.captures_dir / f"{safe_name}.pcapng"

            cmd = [
                "tcpdump",
                "-i",
                resolved_iface,
                "-U",
                "-Z",
                self._guest_username,
                "-w",
                str(out_file),
            ]
            if filter_tokens:
                cmd.append("--")
                cmd.extend(filter_tokens)

            try:
                proc = await self._spawn_fn(cmd)
            except FileNotFoundError as exc:
                raise ValueError(f"tcpdump binary not found: {exc}") from exc
            except OSError as exc:
                raise ValueError(f"Failed to start tcpdump: {exc}") from exc

            await asyncio.sleep(0.2)
            if proc.returncode is not None:
                err_txt = ""
                if getattr(proc, "stderr", None) is not None:
                    err_txt = (await proc.stderr.read()).decode("utf-8", errors="replace").strip()
                raise ValueError(err_txt or f"tcpdump exited immediately with code {proc.returncode}")
            self._active = CaptureSession(
                name=safe_name,
                file_path=out_file,
                interface=resolved_iface,
                started_at=time.monotonic(),
                process=proc,
            )
            return {
                "status": "started",
                "name": safe_name,
                "interface": resolved_iface,
                "file_path": str(out_file),
                "rel_path": f"captures/{safe_name}.pcapng",
            }

    async def stop(self) -> dict[str, Any]:
        async with self._get_lock():
            if self._active is None:
                return {"status": "idle", "file_path": None, "size_bytes": 0}

            session = self._active
            self._active = None
            proc = session.process

            if proc.returncode is None:
                if os.name == "posix":
                    import signal

                    proc.send_signal(signal.SIGINT)
                else:
                    proc.terminate()
                try:
                    await asyncio.wait_for(proc.wait(), timeout=3.0)
                except asyncio.TimeoutError:
                    proc.kill()
                    await proc.wait()

            size_bytes = session.file_path.stat().st_size if session.file_path.is_file() else 0
            return {
                "status": "stopped",
                "name": session.name,
                "file_path": str(session.file_path),
                "rel_path": f"captures/{session.name}.pcapng",
                "size_bytes": size_bytes,
            }
