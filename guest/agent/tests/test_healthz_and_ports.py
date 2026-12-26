"""Tests for /v1/healthz metrics, network counters, and /proc/net port discovery."""

from __future__ import annotations

from pathlib import Path

from aiohttp.test_utils import TestClient, TestServer

from tinsley_agent.app import create_app
from tinsley_agent.config import RuntimeConfig
from tinsley_agent.metrics import MetricsCollector


def _setup_fake_proc_and_sys(tmp_path: Path) -> tuple[Path, Path]:
    proc = tmp_path / "proc"
    (proc / "net").mkdir(parents=True)

    (proc / "stat").write_text(
        "cpu  100 0 50 850 0 0 0 0 0 0\n",
        encoding="utf-8",
    )
    (proc / "meminfo").write_text(
        "MemTotal:        2048000 kB\n"
        "MemFree:          512000 kB\n"
        "MemAvailable:    1024000 kB\n",
        encoding="utf-8",
    )
    # 0.0.0.0:8000 (0x1F40) -> listening (0A), inode 1001
    # 0.0.0.0:7700 (0x1E14) -> listening (0A), internal excluded
    # 127.0.0.1:5901 (0x170D) -> listening (0A), internal excluded
    # 0.0.0.0:22 (0x0016) -> listening (0A)
    (proc / "net" / "tcp").write_text(
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        "   0: 00000000:1F40 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1001 1 000\n"
        "   1: 00000000:1E14 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 1002 1 000\n"
        "   2: 0100007F:170D 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1003 1 000\n"
        "   3: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 1004 1 000\n",
        encoding="utf-8",
    )
    # IPv6 :::9000 (0x2328) listening (0A)
    (proc / "net" / "tcp6").write_text(
        "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        "   0: 00000000000000000000000000000000:2328 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1005 1 000\n",
        encoding="utf-8",
    )
    # UDP 0.0.0.0:5353 (0x14E9) state 07
    (proc / "net" / "udp").write_text(
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        "   0: 00000000:14E9 00000000:0000 07 00000000:00000000 00:00000000 00000000  1000        0 1006 1 000\n",
        encoding="utf-8",
    )
    (proc / "net" / "udp6").write_text(
        "  sl  local_address                         remote_address                        st\n",
        encoding="utf-8",
    )

    sys_net = tmp_path / "sys_net"
    eth0_stats = sys_net / "eth0" / "statistics"
    eth0_stats.mkdir(parents=True)
    (eth0_stats / "rx_bytes").write_text("123456\n", encoding="utf-8")
    (eth0_stats / "tx_bytes").write_text("654321\n", encoding="utf-8")
    return proc, sys_net


async def test_healthz_metrics_and_listening_ports(tmp_path: Path) -> None:
    proc, sys_net = _setup_fake_proc_and_sys(tmp_path)
    home = tmp_path / "home" / "tinsley"
    home.mkdir(parents=True)

    cfg = RuntimeConfig(
        agent_token="tok",
        home_root=home,
        proc_root=proc,
        sys_net_root=sys_net,
    )
    collector = MetricsCollector(proc_root=proc, sys_net_root=sys_net, home_root=home)
    app = create_app(cfg, metrics=collector)

    async with TestClient(TestServer(app)) as client:
        resp = await client.get("/v1/healthz", headers={"Authorization": "Bearer tok"})
        assert resp.status == 200
        body = await resp.json()

        assert body["ready"] is True
        assert body["memory"]["total_bytes"] == 2048000 * 1024
        assert body["memory"]["percent"] == 50.0
        assert body["network"] == {"interface": "eth0", "rx_bytes": 123456, "tx_bytes": 654321}

        ports = {(p["protocol"], p["bind_addr"], p["port"]) for p in body["listening_ports"]}
        assert ("tcp", "0.0.0.0", 22) in ports
        assert ("tcp", "0.0.0.0", 8000) in ports
        assert ("tcp", "::", 9000) in ports
        assert ("udp", "0.0.0.0", 5353) in ports
        # Internal ports 7700 & 5901 must be excluded
        assert all(p["port"] not in (7700, 5901) for p in body["listening_ports"])


def test_detect_primary_interface_fallback(tmp_path: Path) -> None:
    from tinsley_agent.metrics import detect_primary_interface

    sys_net = tmp_path / "sys_net"
    (sys_net / "lo" / "statistics").mkdir(parents=True)
    (sys_net / "enp0s2" / "statistics").mkdir(parents=True)
    assert detect_primary_interface(sys_net) == "enp0s2"


def test_discover_listening_ports_caches_unchanged_inodes_and_early_exits(
    tmp_path: Path,
    monkeypatch,
) -> None:
    from tinsley_agent.metrics import MetricsCollector

    proc, sys_net = _setup_fake_proc_and_sys(tmp_path)
    (proc / "net" / "tcp").write_text(
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        "   0: 00000000:1F40 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1001 1 000\n",
        encoding="utf-8",
    )
    (proc / "net" / "tcp6").write_text("  sl\n", encoding="utf-8")
    (proc / "net" / "udp").write_text("  sl\n", encoding="utf-8")
    (proc / "net" / "udp6").write_text("  sl\n", encoding="utf-8")

    links: dict[Path, str] = {}
    for pid, ino, comm in [(101, "1001", "python3"), (102, "2002", "nginx"), (999, "9999", "tail")]:
        fd_dir = proc / str(pid) / "fd"
        fd_dir.mkdir(parents=True)
        (proc / str(pid) / "comm").write_text(comm + "\n", encoding="utf-8")
        fd_file = fd_dir / "0"
        fd_file.write_text("", encoding="utf-8")
        links[fd_file] = f"socket:[{ino}]"

    calls = 0

    def fake_readlink(path: Path | str) -> str:
        nonlocal calls
        calls += 1
        return links[Path(path)]

    monkeypatch.setattr("tinsley_agent.metrics.os.readlink", fake_readlink)
    collector = MetricsCollector(proc_root=proc, sys_net_root=sys_net, home_root=tmp_path)

    # First poll scans until inode 1001 is found and skips scanning later PIDs when early-exit hits
    ports1 = collector.discover_listening_ports()
    assert len(ports1) == 1
    assert ports1[0]["process"] == "python3"
    assert calls >= 1
    assert calls < len(links)  # early-exited before scanning PID 999 (unless iterdir order puts 999 first; 101/102 < 999)

    # Second poll with unchanged inode set performs ZERO readlink calls
    prev_calls = calls
    ports2 = collector.discover_listening_ports()
    assert len(ports2) == 1
    assert calls == prev_calls

    # New listening port immediately invalidates cache and resolves the new process
    (proc / "net" / "tcp").write_text(
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        "   0: 00000000:1F40 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1001 1 000\n"
        "   1: 00000000:0050 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 2002 1 000\n",
        encoding="utf-8",
    )
    ports3 = collector.discover_listening_ports()
    assert {(p["port"], p["process"]) for p in ports3} == {(80, "nginx"), (8000, "python3")}
    assert calls > prev_calls
