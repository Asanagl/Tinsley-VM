"""Tests for POST /v1/exec and WS /v1/pty (including Windows shim)."""

from __future__ import annotations

import asyncio
import json
import sys
from pathlib import Path

from aiohttp import WSMsgType
from aiohttp.test_utils import TestClient, TestServer

from tinsley_agent.app import create_app
from tinsley_agent.config import RuntimeConfig


async def test_exec_success_and_validation(tmp_path: Path) -> None:
    cfg = RuntimeConfig(agent_token="tok", home_root=tmp_path)
    app = create_app(cfg)
    async with TestClient(TestServer(app)) as client:
        headers = {"Authorization": "Bearer tok"}

        bad = await client.post("/v1/exec", headers=headers, json={})
        assert bad.status == 400

        cmd = f'"{sys.executable}" -c "print(\'hello_tinsley\')"'
        resp = await client.post("/v1/exec", headers=headers, json={"command": cmd})
        assert resp.status == 200
        data = await resp.json()
        assert data["exit_code"] == 0
        assert "hello_tinsley" in data["stdout"]
        assert data["timed_out"] is False


async def test_exec_timeout(tmp_path: Path) -> None:
    cfg = RuntimeConfig(agent_token="tok", home_root=tmp_path)
    app = create_app(cfg)
    async with TestClient(TestServer(app)) as client:
        cmd = f'"{sys.executable}" -c "import time; time.sleep(5)"'
        resp = await client.post(
            "/v1/exec",
            headers={"Authorization": "Bearer tok"},
            json={"command": cmd, "timeout_sec": 0.2},
        )
        assert resp.status == 200
        data = await resp.json()
        assert data["timed_out"] is True


async def test_pty_websocket_io_and_resize(tmp_path: Path) -> None:
    cfg = RuntimeConfig(agent_token="tok", home_root=tmp_path)
    app = create_app(cfg)
    async with TestClient(TestServer(app)) as client:
        async with client.ws_connect(
            "/v1/pty?cols=80&rows=24",
            headers={"Authorization": "Bearer tok"},
        ) as ws:
            await ws.send_str(json.dumps({"type": "resize", "cols": 120, "rows": 40}))
            await ws.send_str("echo PTY_MARKER_123\r\n")

            collected = b""
            deadline = asyncio.get_running_loop().time() + 5.0
            while asyncio.get_running_loop().time() < deadline:
                try:
                    msg = await ws.receive(timeout=1.0)
                except asyncio.TimeoutError:
                    continue
                if msg.type == WSMsgType.BINARY:
                    collected += msg.data
                    if b"PTY_MARKER_123" in collected:
                        break
                elif msg.type in (WSMsgType.CLOSE, WSMsgType.CLOSED, WSMsgType.ERROR):
                    break

            assert b"PTY_MARKER_123" in collected
            await ws.send_str("exit\r\n")
            await ws.close()


async def test_pty_websocket_query_token_auth(tmp_path: Path) -> None:
    cfg = RuntimeConfig(agent_token="tok", home_root=tmp_path)
    app = create_app(cfg)
    async with TestClient(TestServer(app)) as client:
        async with client.ws_connect("/v1/pty?cols=80&rows=24&token=tok") as ws:
            await ws.send_str("exit\r\n")
            await ws.close()


async def test_pty_invalid_dimensions_return_400(tmp_path: Path) -> None:
    from tinsley_agent.pty_shim import clamp_dimensions

    assert clamp_dimensions(0, 9999) == (1, 500)
    cfg = RuntimeConfig(agent_token="tok", home_root=tmp_path)
    app = create_app(cfg)
    async with TestClient(TestServer(app)) as client:
        resp = await client.get(
            "/v1/pty?cols=abc&rows=24",
            headers={"Authorization": "Bearer tok"},
        )
        assert resp.status == 400

        bad_shell = await client.get(
            "/v1/pty?cols=80&rows=24&shell=pwsh",
            headers={"Authorization": "Bearer tok"},
        )
        assert bad_shell.status == 400


async def test_zsh_shell_preference_profile_and_setup_endpoint(tmp_path: Path, monkeypatch) -> None:
    from tinsley_agent import bootstrap, pty_shim

    # Preferred shell picks zsh over bash, honors requested bash, skips nologin
    monkeypatch.setattr(
        pty_shim,
        "_is_valid_shell_path",
        lambda p: p in ("/usr/bin/zsh", "/bin/bash", "/bin/sh"),
    )
    monkeypatch.setattr(
        pty_shim.shutil,
        "which",
        lambda name: {"zsh": "/usr/bin/zsh", "bash": "/bin/bash", "sh": "/bin/sh"}.get(name),
    )
    assert pty_shim.resolve_preferred_shell("/bin/bash") == "/usr/bin/zsh"
    assert pty_shim.resolve_preferred_shell("/usr/sbin/nologin") == "/usr/bin/zsh"
    assert pty_shim.resolve_preferred_shell("/usr/bin/zsh", requested="bash") == "/bin/bash"
    assert pty_shim.resolve_preferred_shell("/usr/bin/zsh", requested="invalid") == "/usr/bin/zsh"

    # Profile creation & non-clobber preservation
    cfg = RuntimeConfig(agent_token="tok", home_root=tmp_path, guest_username="alice")
    assert bootstrap.ensure_zsh_profile(cfg) is True
    zshrc = tmp_path / ".zshrc"
    assert zshrc.is_file()
    assert bootstrap.ZSHRC_MARKER in zshrc.read_text(encoding="utf-8")
    assert bootstrap.ensure_zsh_profile(cfg) is False

    custom = "# my custom zshrc\nexport FOO=1\n"
    zshrc.write_text(custom, encoding="utf-8")
    assert bootstrap.ensure_zsh_profile(cfg) is False
    assert zshrc.read_text(encoding="utf-8") == custom

    # healthz includes shell status
    app = create_app(cfg)
    async with TestClient(TestServer(app)) as client:
        hz = await client.get("/v1/healthz", headers={"Authorization": "Bearer tok"})
        assert hz.status == 200
        hz_data = await hz.json()
        assert "shell" in hz_data
        assert hz_data["shell"]["zshrc_configured"] is True

        # Auth required on POST /v1/shell/setup-zsh
        unauth = await client.post("/v1/shell/setup-zsh")
        assert unauth.status == 401

    # setup_zsh_shell invokes apt-get/usermod via runner cleanly
    cmds: list[list[str]] = []

    async def fake_runner(cmd: list[str]) -> tuple[int, str, str]:
        cmds.append(cmd)
        return 0, "ok", ""

    monkeypatch.setattr(bootstrap, "_find_zsh_binary", lambda: "/usr/bin/zsh")
    res = await bootstrap.setup_zsh_shell(cfg, run_cmd=fake_runner)
    assert res["ok"] is True
    assert res["shell"]["default"] == "zsh"
    assert any(c[:2] == ["usermod", "-s"] and "alice" in c for c in cmds)
