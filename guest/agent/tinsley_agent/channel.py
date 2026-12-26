"""Virtio-serial NDJSON push channel for tinsley-agent (v0.3.0).

Wire protocol (single-line UTF-8 JSON <= 64 KiB, every frame includes ``"v": 1``):
- Host -> Guest:
  - ``{"v":1,"type":"auth","token":"..."}`` (must be sent first)
  - ``{"v":1,"type":"rate","interval_ms":2000|0}``
  - ``{"v":1,"type":"ping","id":...}``
- Guest -> Host (emitted only after valid auth):
  - ``{"v":1,"type":"hello","rev":"...","kernel":"...","boot_monotonic_ms":...}``
  - ``{"v":1,"type":"health","data":<exact /v1/healthz JSON>}``
  - ``{"v":1,"type":"event","kind":"ports_changed"|"desktop_changed"|"capture_changed"}``
    (immediately followed by a ``health`` frame)
  - ``{"v":1,"type":"pong","id":...}``
"""

from __future__ import annotations

import asyncio
import contextlib
import errno
import hmac
import json
import logging
import os
import platform
import select
import time
from pathlib import Path
from typing import Any, Awaitable, Callable, Protocol

from . import __version__

logger = logging.getLogger("tinsley_agent.channel")

DEFAULT_VIRTIO_PORT_PATH = "/dev/virtio-ports/org.tinsley.agent"
PROTOCOL_VERSION = 1
MAX_LINE_BYTES = 64 * 1024
DEFAULT_HEALTH_INTERVAL_MS = 2000
IDLE_BACKOFF_SEC = 0.2
DEFAULT_POLL_TIMEOUT_MS = 100
DEFAULT_CHANGE_POLL_SEC = 0.5
DEFAULT_DEVICE_WAIT_TIMEOUT_SEC = 15.0
DEFAULT_DEVICE_POLL_SEC = 0.25
READ_CHUNK_SIZE = 8192
WRITE_TIMEOUT_SEC = 1.0

HealthBuilder = Callable[[], Awaitable[dict[str, Any]]]
SleepFn = Callable[[float], Awaitable[None]]
ClockFn = Callable[[], float]


class ChannelTransport(Protocol):
    """Minimal byte-stream transport abstraction for virtio-serial and tests."""

    async def read_chunk(self) -> tuple[bytes, bool]:
        """Read available bytes and return ``(data, hup)``.

        When ``hup`` is ``True`` or ``data == b""`` on a real HUP signal,
        the caller resets auth, backs off ``IDLE_BACKOFF_SEC``, and keeps the
        transport open for the next host connection.
        """
        ...

    async def write_bytes(self, data: bytes) -> None:
        """Write raw framed bytes to the host."""
        ...

    def close(self) -> None:
        """Release underlying OS descriptor if owned."""
        ...


class PosixVirtioSerialTransport:
    """Non-blocking POSIX virtio-serial char device transport.

    Keeps the file descriptor open across host disconnects so reconnection
    works seamlessly without reopening ``/dev/virtio-ports/org.tinsley.agent``.
    Uses ``select.poll()`` inside a worker thread with a bounded timeout to
    avoid tight CPU spins on ``POLLHUP``.
    """

    def __init__(
        self,
        path: str | Path = DEFAULT_VIRTIO_PORT_PATH,
        *,
        poll_timeout_ms: int = DEFAULT_POLL_TIMEOUT_MS,
    ) -> None:
        self.path = Path(path)
        self._poll_timeout_ms = max(10, int(poll_timeout_ms))
        self._fd: int | None = os.open(str(self.path), os.O_RDWR | os.O_NONBLOCK)
        self._poll = select.poll()
        self._poll.register(self._fd, select.POLLIN | select.POLLHUP | select.POLLERR)

    def _poll_and_read_sync(self) -> tuple[bytes, bool]:
        fd = self._fd
        if fd is None:
            return b"", True
        try:
            events = self._poll.poll(self._poll_timeout_ms)
        except OSError as exc:
            if exc.errno == errno.EINTR:
                return b"", False
            return b"", True

        if not events:
            # Idle poll timeout (host still connected or no data yet).
            return b"", False

        _, revents = events[0]
        hup = bool(revents & (select.POLLHUP | select.POLLERR | select.POLLNVAL))
        if revents & select.POLLIN:
            try:
                data = os.read(fd, READ_CHUNK_SIZE)
            except BlockingIOError:
                return b"", hup
            except OSError as exc:
                if exc.errno in (errno.EAGAIN, errno.EWOULDBLOCK):
                    return b"", hup
                return b"", True
            if data == b"":
                return b"", True
            return data, hup

        if hup:
            return b"", True
        return b"", False

    async def read_chunk(self) -> tuple[bytes, bool]:
        return await asyncio.to_thread(self._poll_and_read_sync)

    def _write_sync(self, data: bytes) -> None:
        fd = self._fd
        if fd is None:
            raise OSError(errno.EBADF, "virtio-serial descriptor closed")
        view = memoryview(data)
        total = 0
        deadline = time.monotonic() + WRITE_TIMEOUT_SEC
        while total < len(data):
            try:
                written = os.write(fd, view[total:])
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    raise TimeoutError("virtio-serial write timed out")
                time.sleep(0.005)
                continue
            except OSError as exc:
                if exc.errno in (errno.EAGAIN, errno.EWOULDBLOCK):
                    if time.monotonic() >= deadline:
                        raise TimeoutError("virtio-serial write timed out")
                    time.sleep(0.005)
                    continue
                raise
            if written <= 0:
                raise BrokenPipeError("virtio-serial short write returned 0")
            total += written

    async def write_bytes(self, data: bytes) -> None:
        await asyncio.to_thread(self._write_sync, data)

    def close(self) -> None:
        fd = self._fd
        self._fd = None
        if fd is not None:
            with contextlib.suppress(OSError):
                self._poll.unregister(fd)
            with contextlib.suppress(OSError):
                os.close(fd)


def encode_frame(payload: dict[str, Any]) -> bytes | None:
    """Serialize a v1 NDJSON frame, returning ``None`` if it exceeds ``MAX_LINE_BYTES``."""
    frame = {"v": PROTOCOL_VERSION, **payload}
    raw = json.dumps(frame, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    if len(raw) > MAX_LINE_BYTES:
        logger.warning(
            "Dropping outgoing channel frame (%d bytes > %d limit)",
            len(raw),
            MAX_LINE_BYTES,
        )
        return None
    return raw + b"\n"


def _ports_fingerprint(payload: dict[str, Any]) -> frozenset[tuple[Any, Any, Any]]:
    ports = payload.get("listening_ports")
    if not isinstance(ports, list):
        return frozenset()
    result: set[tuple[Any, Any, Any]] = set()
    for item in ports:
        if isinstance(item, dict):
            result.add((item.get("protocol"), item.get("bind_addr"), item.get("port")))
    return frozenset(result)


def _desktop_fingerprint(payload: dict[str, Any]) -> dict[str, Any]:
    desk = payload.get("desktop")
    return dict(desk) if isinstance(desk, dict) else {}


def _capture_fingerprint(payload: dict[str, Any]) -> dict[str, Any]:
    cap = payload.get("capture")
    return dict(cap) if isinstance(cap, dict) else {}


class AgentChannelServer:
    """Manages the guest-side virtio-serial push channel session state machine."""

    def __init__(
        self,
        *,
        expected_token: str,
        health_builder: HealthBuilder,
        device_path: str | Path = DEFAULT_VIRTIO_PORT_PATH,
        transport_factory: Callable[[], ChannelTransport] | None = None,
        agent_rev: str = __version__,
        kernel_release: str | None = None,
        sleep_fn: SleepFn = asyncio.sleep,
        clock_fn: ClockFn = time.monotonic,
        change_poll_sec: float = DEFAULT_CHANGE_POLL_SEC,
        idle_backoff_sec: float = IDLE_BACKOFF_SEC,
        device_wait_timeout_sec: float = DEFAULT_DEVICE_WAIT_TIMEOUT_SEC,
        device_poll_sec: float = DEFAULT_DEVICE_POLL_SEC,
    ) -> None:
        self._expected_token = expected_token
        self._health_builder = health_builder
        self._device_path = Path(device_path)
        self._transport_factory = transport_factory
        self._agent_rev = agent_rev
        self._kernel_release = kernel_release if kernel_release is not None else platform.release()
        self._sleep = sleep_fn
        self._clock = clock_fn
        self._change_poll_sec = max(0.01, float(change_poll_sec))
        self._idle_backoff_sec = max(0.0, float(idle_backoff_sec))
        self._device_wait_timeout_sec = max(0.0, float(device_wait_timeout_sec))
        self._device_poll_sec = max(0.01, float(device_poll_sec))

        self._authed = False
        self._interval_ms = DEFAULT_HEALTH_INTERVAL_MS
        self._line_buf = bytearray()
        self._discarding_oversize = False
        self._last_health_sent = 0.0
        self._last_change_poll = 0.0
        self._last_ports: frozenset[tuple[Any, Any, Any]] | None = None
        self._last_desktop: dict[str, Any] | None = None
        self._last_capture: dict[str, Any] | None = None

    @property
    def is_authenticated(self) -> bool:
        return self._authed

    @property
    def interval_ms(self) -> int:
        return self._interval_ms

    def _reset_session(self) -> None:
        self._authed = False
        self._interval_ms = DEFAULT_HEALTH_INTERVAL_MS
        self._line_buf.clear()
        self._discarding_oversize = False
        self._last_ports = None
        self._last_desktop = None
        self._last_capture = None
        self._last_health_sent = 0.0
        self._last_change_poll = 0.0

    async def _open_transport(self) -> ChannelTransport | None:
        if self._transport_factory is not None:
            return self._transport_factory()
        if os.name != "posix":
            logger.info("Virtio-serial push channel disabled on non-POSIX platform")
            return None

        deadline = self._clock() + self._device_wait_timeout_sec
        last_err: OSError | None = None
        while True:
            if self._device_path.exists():
                try:
                    return PosixVirtioSerialTransport(self._device_path)
                except OSError as exc:
                    last_err = exc
                    if exc.errno not in (errno.ENOENT, errno.ENXIO, errno.EAGAIN):
                        logger.warning("Failed to open %s: %s", self._device_path, exc)
                        return None
            remaining = deadline - self._clock()
            if remaining <= 0:
                break
            await self._sleep(min(self._device_poll_sec, remaining))

        if last_err is not None:
            logger.warning(
                "Failed to open %s within %.1fs: %s",
                self._device_path,
                self._device_wait_timeout_sec,
                last_err,
            )
        else:
            logger.info(
                "Virtio-serial device %s absent after %.1fs; push channel disabled",
                self._device_path,
                self._device_wait_timeout_sec,
            )
        return None

    async def _send_frame(self, transport: ChannelTransport, payload: dict[str, Any]) -> bool:
        encoded = encode_frame(payload)
        if encoded is None:
            return True
        try:
            await transport.write_bytes(encoded)
            return True
        except (OSError, TimeoutError) as exc:
            logger.debug("Channel write failed (%s); resetting auth", exc)
            self._reset_session()
            return False

    async def _emit_hello_and_initial_health(self, transport: ChannelTransport) -> bool:
        now = self._clock()
        hello = {
            "type": "hello",
            "rev": self._agent_rev,
            "kernel": self._kernel_release,
            "boot_monotonic_ms": int(now * 1000),
        }
        if not await self._send_frame(transport, hello):
            return False
        payload = await self._health_builder()
        self._last_ports = _ports_fingerprint(payload)
        self._last_desktop = _desktop_fingerprint(payload)
        self._last_capture = _capture_fingerprint(payload)
        self._last_health_sent = now
        self._last_change_poll = now
        return await self._send_frame(transport, {"type": "health", "data": payload})

    async def _handle_line(self, transport: ChannelTransport, raw_line: bytes) -> bool:
        stripped = raw_line.strip()
        if not stripped:
            return True
        try:
            msg = json.loads(stripped.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError):
            logger.debug("Ignoring invalid JSON frame on push channel")
            return True
        if not isinstance(msg, dict) or msg.get("v") != PROTOCOL_VERSION or isinstance(msg.get("v"), bool):
            logger.debug("Ignoring frame with invalid protocol version on push channel")
            return True

        msg_type = msg.get("type")
        if msg_type == "auth":
            token = msg.get("token")
            if (
                isinstance(token, str)
                and self._expected_token
                and hmac.compare_digest(token, self._expected_token)
            ):
                self._authed = True
                self._interval_ms = DEFAULT_HEALTH_INTERVAL_MS
                return await self._emit_hello_and_initial_health(transport)
            # Invalid auth always drops session authentication and sends no frames.
            self._reset_session()
            return True

        if not self._authed:
            # Strict auth gating: ignore all non-auth frames before valid auth.
            return True

        if msg_type == "rate":
            raw_interval = msg.get("interval_ms")
            if isinstance(raw_interval, bool) or not isinstance(raw_interval, int) or raw_interval < 0:
                return True
            self._interval_ms = raw_interval
            return True

        if msg_type == "ping":
            return await self._send_frame(transport, {"type": "pong", "id": msg.get("id")})

        return True

    async def _feed_bytes(self, transport: ChannelTransport, data: bytes) -> bool:
        pos = 0
        length = len(data)
        while pos < length:
            nl = data.find(b"\n", pos)
            if self._discarding_oversize:
                if nl == -1:
                    return True
                self._discarding_oversize = False
                pos = nl + 1
                continue

            if nl == -1:
                remaining = data[pos:]
                if len(self._line_buf) + len(remaining) > MAX_LINE_BYTES:
                    logger.warning("Discarding oversize incoming channel frame (> %d bytes)", MAX_LINE_BYTES)
                    self._line_buf.clear()
                    self._discarding_oversize = True
                else:
                    self._line_buf.extend(remaining)
                return True

            segment = data[pos:nl]
            pos = nl + 1
            if len(self._line_buf) + len(segment) > MAX_LINE_BYTES:
                logger.warning("Discarding oversize incoming channel frame (> %d bytes)", MAX_LINE_BYTES)
                self._line_buf.clear()
                continue

            if self._line_buf:
                self._line_buf.extend(segment)
                line = bytes(self._line_buf)
                self._line_buf.clear()
            else:
                line = segment

            if not await self._handle_line(transport, line):
                return False
        return True

    async def _maybe_emit_telemetry(self, transport: ChannelTransport) -> None:
        if not self._authed:
            return
        now = self._clock()
        periodic_due = (
            self._interval_ms > 0
            and (now - self._last_health_sent) >= (self._interval_ms / 1000.0)
        )
        change_due = (now - self._last_change_poll) >= self._change_poll_sec
        if not periodic_due and not change_due:
            return

        payload = await self._health_builder()
        self._last_change_poll = now

        ports = _ports_fingerprint(payload)
        desktop = _desktop_fingerprint(payload)
        capture = _capture_fingerprint(payload)

        changed_kinds: list[str] = []
        if self._last_ports is not None and ports != self._last_ports:
            changed_kinds.append("ports_changed")
        if self._last_desktop is not None and desktop != self._last_desktop:
            changed_kinds.append("desktop_changed")
        if self._last_capture is not None and capture != self._last_capture:
            changed_kinds.append("capture_changed")

        self._last_ports = ports
        self._last_desktop = desktop
        self._last_capture = capture

        if changed_kinds:
            for kind in changed_kinds:
                if not await self._send_frame(transport, {"type": "event", "kind": kind}):
                    return
            self._last_health_sent = now
            await self._send_frame(transport, {"type": "health", "data": payload})
        elif periodic_due:
            self._last_health_sent = now
            await self._send_frame(transport, {"type": "health", "data": payload})

    async def run(self, *, max_iterations: int | None = None) -> None:
        """Run the push channel loop until cancelled or ``max_iterations`` reached."""
        transport = await self._open_transport()
        if transport is None:
            return

        iterations = 0
        try:
            while max_iterations is None or iterations < max_iterations:
                iterations += 1
                data, hup = await transport.read_chunk()
                if data:
                    await self._feed_bytes(transport, data)
                if hup:
                    self._reset_session()
                    await self._sleep(self._idle_backoff_sec)
                    continue
                if self._authed:
                    await self._maybe_emit_telemetry(transport)
        except asyncio.CancelledError:
            raise
        finally:
            self._reset_session()
            transport.close()
