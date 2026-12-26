"""Tests for fw_cfg loading, SSH authorized_keys, and Bearer auth middleware."""

from __future__ import annotations

import json
from pathlib import Path

from aiohttp.test_utils import TestClient, TestServer

from tinsley_agent.app import create_app
from tinsley_agent.bootstrap import configure_ssh_authorized_keys
from tinsley_agent.config import RuntimeConfig, load_fw_cfg


def test_load_fw_cfg_with_null_padding(tmp_path: Path, monkeypatch) -> None:
    fw_file = tmp_path / "fw_cfg.json"
    payload = {
        "agent_token": "secret-token-123",
        "ssh_public_keys": ["ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAItest tinsley@host"],
        "desktop_mode": "vnc",
        "host_proxy_port": 7890,
        "auto_apt_mirror": False,
    }
    fw_file.write_bytes(json.dumps(payload).encode("utf-8") + b"\x00\x00")
    monkeypatch.setenv("TINSLEY_FW_CFG_PATH", str(fw_file))
    monkeypatch.delenv("TINSLEY_AGENT_TOKEN", raising=False)

    cfg = load_fw_cfg()
    assert cfg.agent_token == "secret-token-123"
    assert cfg.ssh_public_keys == ["ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAItest tinsley@host"]
    assert cfg.desktop_mode == "vnc"
    assert cfg.host_proxy_port == 7890
    assert cfg.auto_apt_mirror is False


def test_configure_ssh_authorized_keys_idempotent(tmp_path: Path) -> None:
    cfg = RuntimeConfig(
        agent_token="tok",
        ssh_public_keys=[
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIone user1@host",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAItwo user2@host",
        ],
        home_root=tmp_path / "home" / "tinsley",
    )
    path1 = configure_ssh_authorized_keys(cfg)
    path2 = configure_ssh_authorized_keys(cfg)
    assert path1 is not None and path1 == path2
    lines = path1.read_text(encoding="utf-8").splitlines()
    assert lines == cfg.ssh_public_keys


async def test_auth_middleware_enforced(tmp_path: Path) -> None:
    cfg = RuntimeConfig(agent_token="top-secret", home_root=tmp_path)
    app = create_app(cfg)
    async with TestClient(TestServer(app)) as client:
        resp_missing = await client.get("/v1/healthz")
        assert resp_missing.status == 401

        resp_wrong = await client.get(
            "/v1/healthz",
            headers={"Authorization": "Bearer wrong-token"},
        )
        assert resp_wrong.status == 401

        resp_ok = await client.get(
            "/v1/healthz",
            headers={"Authorization": "Bearer top-secret"},
        )
        assert resp_ok.status == 200
        data = await resp_ok.json()
        assert data["ready"] is True


async def test_auth_unconfigured_returns_503(tmp_path: Path) -> None:
    cfg = RuntimeConfig(agent_token="", home_root=tmp_path)
    app = create_app(cfg)
    async with TestClient(TestServer(app)) as client:
        resp = await client.get("/v1/healthz")
        assert resp.status == 503


async def test_auth_non_ascii_tokens_return_401(tmp_path: Path) -> None:
    cfg = RuntimeConfig(agent_token="top-secret", home_root=tmp_path)
    app = create_app(cfg)
    async with TestClient(TestServer(app)) as client:
        # latin-1 representable non-ASCII header value
        resp_header = await client.get(
            "/v1/healthz",
            headers={"Authorization": "Bearer café-token"},
        )
        assert resp_header.status == 401

        # Full UTF-8 non-ASCII query token on /v1/pty
        resp_query = await client.get(
            "/v1/pty",
            params={"token": "令牌-non-ascii"},
        )
        assert resp_query.status == 401
