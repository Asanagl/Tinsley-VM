"""Tests for guest virtio-serial NDJSON push channel (channel.py)."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

from aiohttp.test_utils import TestClient, TestServer

from tinsley_agent.app import build_healthz_payload, create_app
from tinsley_agent.channel import (
    IDLE_BACKOFF_SEC,
    MAX_LINE_BYTES,
    AgentChannelServer,
    encode_frame,
)
from tinsley_agent.config import RuntimeConfig
from tinsley_agent.metrics import MetricsCollector


class FakeTransport:
    """Scripted in-memory ChannelTransport for deterministic unit tests."""

    def __init__(self, script: list[tuple[bytes, bool]]) -> None:
        self._script = list(script)
        self.written: list[bytes] = []
        self.closed = False

    async def read_chunk(self) -> tuple[bytes, bool]:
        if self._script:
            return self._script.pop(0)
        return b"", False

    async def write_bytes(self, data: bytes) -> None:
        self.written.append(data)

    def close(self) -> None:
        self.closed = True

    def frames(self) -> list[dict[str, Any]]:
        out: list[dict[str, Any]] = []
        for chunk in self.written:
            for line in chunk.splitlines():
                if line.strip():
                    out.append(json.loads(line.decode("utf-8")))
        return out


class FakeClock:
    def __init__(self, start: float = 10.0) -> None:
        self.now = start

    def __call__(self) -> float:
        return self.now

    def advance(self, sec: float) -> None:
        self.now += sec


def _ndjson(obj: dict[str, Any]) -> bytes:
    return (json.dumps(obj) + "\n").encode("utf-8")


async def test_auth_gating_bad_token_and_disconnect_reset() -> None:
    clock = FakeClock(100.0)
    sleeps: list[float] = []

    async def fake_sleep(sec: float) -> None:
        sleeps.append(sec)

    async def health() -> dict[str, Any]:
        return {
            "ready": True,
            "desktop": {"mode": "none", "status": "stopped"},
            "capture": {"active": False, "file_path": None},
            "listening_ports": [],
        }

    script = [
        # Before auth: rate and ping MUST produce zero frames
        (_ndjson({"v": 1, "type": "rate", "interval_ms": 100}), False),
        (_ndjson({"v": 1, "type": "ping", "id": 1}), False),
        # Bad token: MUST produce zero frames
        (_ndjson({"v": 1, "type": "auth", "token": "wrong"}), False),
        (_ndjson({"v": 1, "type": "ping", "id": 2}), False),
        # Valid auth -> hello + initial health
        (_ndjson({"v": 1, "type": "auth", "token": "good-secret"}), False),
        # Ping after valid auth -> pong
        (_ndjson({"v": 1, "type": "ping", "id": 3}), False),
        # Host disconnects (POLLHUP) -> resets auth + backs off 200ms
        (b"", True),
        # Ping after disconnect without re-auth -> ignored (zero new frames)
        (_ndjson({"v": 1, "type": "ping", "id": 4}), False),
        # Re-auth with valid token -> hello + health again
        (_ndjson({"v": 1, "type": "auth", "token": "good-secret"}), False),
    ]
    transport = FakeTransport(script)
    server = AgentChannelServer(
        expected_token="good-secret",
        health_builder=health,
        transport_factory=lambda: transport,
        agent_rev="0.3.0",
        kernel_release="6.12.122",
        sleep_fn=fake_sleep,
        clock_fn=clock,
    )

    await server.run(max_iterations=len(script))

    assert transport.closed is True
    assert sleeps == [IDLE_BACKOFF_SEC]
    frames = transport.frames()
    assert [f["type"] for f in frames] == ["hello", "health", "pong", "hello", "health"]
    assert all(f["v"] == 1 for f in frames)
    assert frames[0]["rev"] == "0.3.0"
    assert frames[0]["kernel"] == "6.12.122"
    assert frames[0]["boot_monotonic_ms"] == 100_000
    assert frames[2]["id"] == 3


async def test_rate_change_2000_to_0_and_state_change_events() -> None:
    clock = FakeClock(0.0)
    state: dict[str, Any] = {
        "ready": True,
        "desktop": {"mode": "none", "status": "stopped"},
        "capture": {"active": False, "file_path": None},
        "listening_ports": [{"protocol": "tcp", "bind_addr": "0.0.0.0", "port": 22}],
    }

    async def health() -> dict[str, Any]:
        return json.loads(json.dumps(state))

    step = 0

    observed_rate_after_switch: int | None = None

    class DynamicTransport(FakeTransport):
        async def read_chunk(self) -> tuple[bytes, bool]:
            nonlocal step, observed_rate_after_switch
            step += 1
            if step == 1:
                return _ndjson({"v": 1, "type": "auth", "token": "tok"}), False
            if step == 2:
                # Advance 2.1s -> periodic health fires (interval=2000ms)
                clock.advance(2.1)
                return b"", False
            if step == 3:
                # Switch rate to 0 (state changes only)
                return _ndjson({"v": 1, "type": "rate", "interval_ms": 0}), False
            if step == 4:
                observed_rate_after_switch = server.interval_ms
                # Advance 5s with NO state change -> NO health frame emitted
                clock.advance(5.0)
                return b"", False
            if step == 5:
                # Change ports, desktop, and capture -> events + immediate health emitted
                state["listening_ports"].append(
                    {"protocol": "tcp", "bind_addr": "0.0.0.0", "port": 8080}
                )
                state["desktop"] = {"mode": "vnc", "status": "running"}
                state["capture"] = {"active": True, "file_path": "/home/tinsley/captures/a.pcapng"}
                clock.advance(1.0)
                return b"", False
            return b"", False

    transport = DynamicTransport([])
    server = AgentChannelServer(
        expected_token="tok",
        health_builder=health,
        transport_factory=lambda: transport,
        sleep_fn=lambda _s: _noop(),
        clock_fn=clock,
        change_poll_sec=0.5,
    )

    await server.run(max_iterations=5)

    frames = transport.frames()
    assert [f["type"] for f in frames] == [
        "hello",
        "health",  # initial after auth
        "health",  # periodic at 2.1s while interval_ms=2000
        "event",
        "event",
        "event",
        "health",  # immediate after change events even though interval_ms=0
    ]
    event_kinds = [f["kind"] for f in frames if f["type"] == "event"]
    assert event_kinds == ["ports_changed", "desktop_changed", "capture_changed"]
    assert observed_rate_after_switch == 0


async def _noop() -> None:
    return None


async def test_pollhup_backoff_is_bounded_and_no_spin() -> None:
    sleeps: list[float] = []

    async def fake_sleep(sec: float) -> None:
        sleeps.append(sec)

    async def health() -> dict[str, Any]:
        return {"ready": True, "desktop": {}, "capture": {}, "listening_ports": []}

    # 5 consecutive POLLHUP / empty reads -> exactly 5 bounded 200ms backoffs
    transport = FakeTransport([(b"", True)] * 5)
    server = AgentChannelServer(
        expected_token="tok",
        health_builder=health,
        transport_factory=lambda: transport,
        sleep_fn=fake_sleep,
    )

    await server.run(max_iterations=5)

    assert len(sleeps) == 5
    assert all(s == IDLE_BACKOFF_SEC for s in sleeps)
    assert transport.frames() == []
    assert server.is_authenticated is False
    assert transport.closed is True


async def test_health_frame_payload_matches_http_healthz(tmp_path: Path) -> None:
    proc = tmp_path / "proc"
    (proc / "net").mkdir(parents=True)
    (proc / "stat").write_text("cpu  100 0 50 850 0 0 0 0 0 0\n", encoding="utf-8")
    (proc / "meminfo").write_text(
        "MemTotal:        2048000 kB\nMemAvailable:    1024000 kB\n",
        encoding="utf-8",
    )
    for name in ("tcp", "tcp6", "udp", "udp6"):
        (proc / "net" / name).write_text("  sl\n", encoding="utf-8")

    sys_net = tmp_path / "sys_net"
    stats = sys_net / "eth0" / "statistics"
    stats.mkdir(parents=True)
    (stats / "rx_bytes").write_text("4096\n", encoding="utf-8")
    (stats / "tx_bytes").write_text("8192\n", encoding="utf-8")

    home = tmp_path / "home" / "tinsley"
    home.mkdir(parents=True)

    cfg = RuntimeConfig(
        agent_token="same-tok",
        distro="debian13",
        home_root=home,
        proc_root=proc,
        sys_net_root=sys_net,
    )
    collector = MetricsCollector(proc_root=proc, sys_net_root=sys_net, home_root=home)
    app = create_app(cfg, metrics=collector)

    async with TestClient(TestServer(app)) as client:
        resp = await client.get("/v1/healthz", headers={"Authorization": "Bearer same-tok"})
        assert resp.status == 200
        http_body = await resp.json()

        transport = FakeTransport([(_ndjson({"v": 1, "type": "auth", "token": "same-tok"}), False)])
        server = AgentChannelServer(
            expected_token="same-tok",
            health_builder=lambda: build_healthz_payload(app),
            transport_factory=lambda: transport,
            sleep_fn=lambda _s: _noop(),
        )
        await server.run(max_iterations=1)

        health_frames = [f for f in transport.frames() if f["type"] == "health"]
        assert len(health_frames) == 1
        assert health_frames[0]["data"] == http_body


async def test_oversize_and_malformed_incoming_lines_discarded() -> None:
    async def health() -> dict[str, Any]:
        return {"ready": True, "desktop": {}, "capture": {}, "listening_ports": []}

    oversize = b'{"v":1,"pad":"' + (b"a" * (MAX_LINE_BYTES + 100)) + b'"}\n'
    script = [
        (oversize, False),
        (b"not-json\n", False),
        (_ndjson({"v": 2, "type": "auth", "token": "tok"}), False),
        (_ndjson({"v": 1, "type": "auth", "token": "tok"}), False),
        (_ndjson({"v": 1, "type": "ping", "id": "after-junk"}), False),
    ]
    transport = FakeTransport(script)
    server = AgentChannelServer(
        expected_token="tok",
        health_builder=health,
        transport_factory=lambda: transport,
        sleep_fn=lambda _s: _noop(),
    )
    await server.run(max_iterations=len(script))

    frames = transport.frames()
    assert [f["type"] for f in frames] == ["hello", "health", "pong"]
    assert frames[2]["id"] == "after-junk"
    # Verify outgoing oversize protection too
    assert encode_frame({"type": "health", "data": {"pad": "x" * (MAX_LINE_BYTES + 1)}}) is None


async def test_channel_gracefully_disabled_when_device_absent(tmp_path: Path) -> None:
    async def health() -> dict[str, Any]:
        return {"ready": True}

    server = AgentChannelServer(
        expected_token="tok",
        health_builder=health,
        device_path=tmp_path / "does-not-exist",
    )
    await server.run()  # Must return immediately without raising


async def test_channel_retries_device_appearance_for_udev_race(
    tmp_path: Path,
    monkeypatch,
) -> None:
    from types import SimpleNamespace

    import tinsley_agent.channel as ch_mod

    device = tmp_path / "org.tinsley.agent"
    clock = FakeClock(0.0)
    sleeps: list[float] = []
    checks = 0
    fake_transport = FakeTransport([(_ndjson({"v": 1, "type": "auth", "token": "tok"}), False)])

    async def fake_sleep(sec: float) -> None:
        nonlocal checks
        sleeps.append(sec)
        clock.advance(sec)
        if checks >= 3 and not device.exists():
            device.write_text("", encoding="utf-8")

    orig_exists = Path.exists

    def tracked_exists(self: Path) -> bool:
        nonlocal checks
        if self == device:
            checks += 1
        return orig_exists(self)

    monkeypatch.setattr(ch_mod, "os", SimpleNamespace(name="posix"))
    monkeypatch.setattr(Path, "exists", tracked_exists)
    monkeypatch.setattr(ch_mod, "PosixVirtioSerialTransport", lambda _p: fake_transport)

    async def health() -> dict[str, Any]:
        return {"ready": True, "desktop": {}, "capture": {}, "listening_ports": []}

    server = AgentChannelServer(
        expected_token="tok",
        health_builder=health,
        device_path=device,
        sleep_fn=fake_sleep,
        clock_fn=clock,
        device_wait_timeout_sec=5.0,
        device_poll_sec=0.25,
    )
    await server.run(max_iterations=1)

    assert len(sleeps) == 3
    assert all(s == 0.25 for s in sleeps)
    assert [f["type"] for f in fake_transport.frames()] == ["hello", "health"]
    assert fake_transport.closed is True


async def test_channel_device_retry_times_out_bounded(
    tmp_path: Path,
    monkeypatch,
) -> None:
    from types import SimpleNamespace

    import tinsley_agent.channel as ch_mod

    device = tmp_path / "never-created"
    clock = FakeClock(0.0)
    sleeps: list[float] = []

    async def fake_sleep(sec: float) -> None:
        sleeps.append(sec)
        clock.advance(sec)

    monkeypatch.setattr(ch_mod, "os", SimpleNamespace(name="posix"))

    async def health() -> dict[str, Any]:
        return {"ready": True}

    server = AgentChannelServer(
        expected_token="tok",
        health_builder=health,
        device_path=device,
        sleep_fn=fake_sleep,
        clock_fn=clock,
        device_wait_timeout_sec=1.0,
        device_poll_sec=0.25,
    )
    await server.run()

    assert sleeps == [0.25, 0.25, 0.25, 0.25]
