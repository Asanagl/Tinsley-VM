"""Tests for custom guest_username, root_password bootstrap, and POST /v1/credentials/root."""

from __future__ import annotations

import asyncio
import shutil
from pathlib import Path

import pytest
from aiohttp.test_utils import TestClient, TestServer

import tinsley_agent.app as app_mod
from tinsley_agent.config import RuntimeConfig, sanitize_guest_username
from tinsley_agent.files import PathTraversalError, resolve_safe_path


def test_custom_guest_username_config_and_path_guard(tmp_path: Path) -> None:
    cfg = RuntimeConfig.from_dict(
        {
            "agent_token": "tok-123",
            "guest_username": "  Tinsley-VM-Kali-1 ",
            "root_password": "RootPassword!1",
        }
    )
    assert cfg.guest_username == "tinsley-vm-kali-1"
    assert cfg.home_root == Path("/home/tinsley-vm-kali-1")
    assert cfg.root_password == "RootPassword!1"

    assert sanitize_guest_username("root") == "tinsley"
    assert sanitize_guest_username("bad;user") == "tinsley"
    assert sanitize_guest_username(None) == "tinsley"

    home = tmp_path / "tinsley-vm-kali-1"
    home.mkdir()
    target = resolve_safe_path(
        home,
        "/home/tinsley-vm-kali-1/notes.txt",
        guest_username="tinsley-vm-kali-1",
    )
    assert target == (home / "notes.txt").resolve()

    try:
        resolve_safe_path(home, "../etc/shadow", guest_username="tinsley-vm-kali-1")
        raise AssertionError("expected PathTraversalError")
    except PathTraversalError:
        pass


async def test_set_root_password_endpoint_auth_and_validation(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    recorded: list[tuple[tuple[object, ...], bytes | None]] = []

    class _FakeProc:
        def __init__(self, args: tuple[object, ...]) -> None:
            self._args = args
            self.returncode = 0

        async def communicate(self, input: bytes | None = None) -> tuple[bytes, bytes]:
            recorded.append((self._args, input))
            return (b"", b"")

    async def _fake_exec(*args: object, **_kwargs: object) -> _FakeProc:
        return _FakeProc(args)

    monkeypatch.setattr(app_mod, "_is_posix", lambda: True)
    monkeypatch.setattr(
        shutil, "which", lambda name: "/usr/sbin/chpasswd" if name == "chpasswd" else None
    )
    monkeypatch.setattr(asyncio, "create_subprocess_exec", _fake_exec)

    cfg = RuntimeConfig(
        agent_token="secret-token-xyz",
        guest_username="tinsley-vm-kali-1",
        home_root=tmp_path,
    )
    app = app_mod.create_app(cfg, enable_channel=False)
    async with TestClient(TestServer(app)) as client:
        unauth = await client.post("/v1/credentials/root", json={"password": "ValidPassword1!"})
        assert unauth.status == 401

        bad_nl = await client.post(
            "/v1/credentials/root",
            headers={"Authorization": "Bearer secret-token-xyz"},
            json={"password": "bad\ntinsley:hacked"},
        )
        assert bad_nl.status == 400

        bad_empty = await client.post(
            "/v1/credentials/root",
            headers={"Authorization": "Bearer secret-token-xyz"},
            json={"password": ""},
        )
        assert bad_empty.status == 400

        ok = await client.post(
            "/v1/credentials/root",
            headers={"Authorization": "Bearer secret-token-xyz"},
            json={"password": "StrongRootPassword!9"},
        )
        assert ok.status == 200
        assert (await ok.json())["ok"] is True
        assert recorded == [(("chpasswd",), b"root:StrongRootPassword!9\n")]
