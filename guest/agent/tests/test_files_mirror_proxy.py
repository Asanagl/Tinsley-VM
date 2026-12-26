"""Tests for /v1/files*, /v1/apt/mirror, and /v1/network/proxy."""

from __future__ import annotations

from pathlib import Path

from aiohttp import FormData
from aiohttp.test_utils import TestClient, TestServer

from tinsley_agent.app import create_app
from tinsley_agent.config import RuntimeConfig


async def test_files_list_upload_download_and_traversal_guard(tmp_path: Path) -> None:
    home = tmp_path / "home" / "tinsley"
    home.mkdir(parents=True)
    cfg = RuntimeConfig(agent_token="tok", home_root=home)
    app = create_app(cfg)

    async with TestClient(TestServer(app)) as client:
        headers = {"Authorization": "Bearer tok"}

        # Multipart upload
        form = FormData()
        form.add_field("path", "captures")
        form.add_field("file", b"hello-pcap", filename="test.pcapng")
        r_up = await client.post("/v1/files/upload", headers=headers, data=form)
        assert r_up.status == 200
        up_data = await r_up.json()
        assert up_data["uploaded"][0]["path"] == "captures/test.pcapng"

        # List directory
        r_ls = await client.get("/v1/files?path=captures", headers=headers)
        assert r_ls.status == 200
        ls_data = await r_ls.json()
        assert [e["name"] for e in ls_data["entries"]] == ["test.pcapng"]

        # /home/tinsley/ prefix normalization
        r_ls_abs = await client.get("/v1/files?path=/home/tinsley/captures", headers=headers)
        assert r_ls_abs.status == 200
        assert [e["name"] for e in (await r_ls_abs.json())["entries"]] == ["test.pcapng"]

        # Dangling / out-of-root symlinks must not crash list_directory (skip if OS disallows symlinks)
        outside_file = tmp_path / "outside.txt"
        outside_file.write_text("secret", encoding="utf-8")
        try:
            (home / "captures" / "dangling").symlink_to(home / "captures" / "does-not-exist")
            (home / "captures" / "escape").symlink_to(outside_file)
            r_ls_sym = await client.get("/v1/files?path=captures", headers=headers)
            assert r_ls_sym.status == 200
            assert [e["name"] for e in (await r_ls_sym.json())["entries"]] == ["test.pcapng"]
        except OSError:
            pass

        # Download file
        r_dl = await client.get("/v1/files/download?path=captures/test.pcapng", headers=headers)
        assert r_dl.status == 200
        assert await r_dl.read() == b"hello-pcap"

        # Path traversal attempts must be blocked with 403
        r_trav1 = await client.get("/v1/files?path=../../etc", headers=headers)
        assert r_trav1.status == 403
        r_trav2 = await client.get("/v1/files/download?path=../secret.txt", headers=headers)
        assert r_trav2.status == 403
        r_trav3 = await client.post(
            "/v1/files/upload?path=../../evil.sh",
            headers=headers,
            data=b"bad",
        )
        assert r_trav3.status == 403


async def test_apt_mirror_concurrent_probe_and_atomic_write(tmp_path: Path) -> None:
    sources_path = tmp_path / "etc" / "apt" / "sources.list.d" / "debian.sources"
    cfg = RuntimeConfig(
        agent_token="tok",
        distro="debian13",
        home_root=tmp_path,
        apt_sources_path=sources_path,
    )

    async def fake_probe(name: str, _url: str) -> float | None:
        return {"ustc": 12.5, "tuna": 28.0, "aliyun": 45.2, "official": None}[name]

    app = create_app(cfg, mirror_probe_fn=fake_probe)
    async with TestClient(TestServer(app)) as client:
        resp = await client.post(
            "/v1/apt/mirror",
            headers={"Authorization": "Bearer tok"},
            json={"mirror": "auto"},
        )
        assert resp.status == 200
        data = await resp.json()
        assert data["selected"] == "ustc"
        assert sources_path.is_file()
        text = sources_path.read_text(encoding="utf-8")
        assert "https://mirrors.ustc.edu.cn/debian" in text
        assert "Suites: trixie trixie-updates" in text


async def test_network_proxy_sync_and_clear(tmp_path: Path) -> None:
    apt_conf = tmp_path / "etc" / "apt" / "apt.conf.d" / "99tinsley-proxy"
    profile_sh = tmp_path / "etc" / "profile.d" / "tinsley-proxy.sh"
    cfg = RuntimeConfig(
        agent_token="tok",
        home_root=tmp_path,
        apt_proxy_conf_path=apt_conf,
        profile_proxy_path=profile_sh,
    )
    app = create_app(cfg)

    async with TestClient(TestServer(app)) as client:
        headers = {"Authorization": "Bearer tok"}

        r_on = await client.post(
            "/v1/network/proxy",
            headers=headers,
            json={"enabled": True, "port": 7890},
        )
        assert r_on.status == 200
        d_on = await r_on.json()
        assert d_on["proxy_url"] == "http://10.0.2.2:7890"
        assert "http://10.0.2.2:7890" in apt_conf.read_text(encoding="utf-8")
        assert "http://10.0.2.2:7890" in profile_sh.read_text(encoding="utf-8")

        r_off = await client.post(
            "/v1/network/proxy",
            headers=headers,
            json={"enabled": False},
        )
        assert r_off.status == 200
        assert not apt_conf.exists()
        assert not profile_sh.exists()
