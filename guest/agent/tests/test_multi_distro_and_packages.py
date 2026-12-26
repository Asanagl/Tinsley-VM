"""Tests for v0.1.2 multi-distro mirrors, dnf proxy, os-release detection, and modular toolkits."""

from __future__ import annotations

from pathlib import Path

from aiohttp import FormData
from aiohttp.test_utils import TestClient, TestServer

from tinsley_agent.app import create_app
from tinsley_agent.apt_mirror import select_fastest_mirror
from tinsley_agent.bootstrap import ensure_root_resized
from tinsley_agent.config import RuntimeConfig, detect_os_release
from tinsley_agent.packages import (
    get_package_catalog,
    install_toolkits,
    resolve_packages_for_distro,
)
from tinsley_agent.proxy import apply_proxy


def test_detect_os_release_all_supported_distros(tmp_path: Path) -> None:
    cases = [
        ('ID=debian\nVERSION_ID="13"\n', "debian13", "apt"),
        ('ID=ubuntu\nVERSION_ID="24.04"\n', "ubuntu2404", "apt"),
        ('ID="centos"\nVERSION_ID="9"\n', "centos_stream9", "dnf"),
        ("ID=fedora\nVERSION_ID=42\n", "fedora42", "dnf"),
        ("ID=kali\nVERSION_ID=2026.3\n", "kali", "apt"),
    ]
    for idx, (content, expected_distro, expected_mgr) in enumerate(cases):
        f = tmp_path / f"os-release-{idx}"
        f.write_text(content, encoding="utf-8")
        info = detect_os_release(f)
        assert info == {"distro_id": expected_distro, "pkg_manager": expected_mgr}


async def test_multi_distro_mirror_writers_ubuntu_kali_and_dnf(tmp_path: Path) -> None:
    async def pick_ustc(name: str, _url: str) -> float | None:
        return 10.0 if name == "ustc" else 50.0

    # Ubuntu 24.04 DEB822
    ubuntu_sources = tmp_path / "ubuntu.sources"
    res_u = await select_fastest_mirror(
        mirror="auto",
        sources_path=ubuntu_sources,
        probe_fn=pick_ustc,
        distro_id="ubuntu2404",
    )
    assert res_u["selected"] == "ustc"
    u_text = ubuntu_sources.read_text(encoding="utf-8")
    assert "https://mirrors.ustc.edu.cn/ubuntu" in u_text
    assert "Suites: noble noble-updates noble-backports" in u_text

    # Kali sources.list
    kali_sources = tmp_path / "kali.list"
    res_k = await select_fastest_mirror(
        mirror="auto",
        sources_path=kali_sources,
        probe_fn=pick_ustc,
        distro_id="kali",
    )
    assert res_k["selected"] == "ustc"
    assert "deb https://mirrors.ustc.edu.cn/kali kali-rolling" in kali_sources.read_text(
        encoding="utf-8"
    )

    # Stock CentOS Stream 9 dnf repo rewrite (metalink-only without #baseurl=, keeps gpgcheck)
    yum_dir = tmp_path / "yum.repos.d"
    yum_dir.mkdir()
    centos_repo = yum_dir / "centos.repo"
    centos_repo.write_text(
        "[baseos]\n"
        "name=CentOS Stream $releasever - BaseOS\n"
        "metalink=https://mirrors.centos.org/metalink?repo=centos-baseos-$stream&arch=$basearch\n"
        "gpgcheck=1\n"
        "gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-centosofficial\n\n"
        "[extras-common]\n"
        "name=CentOS Stream $releasever - Extras packages\n"
        "metalink=https://mirrors.centos.org/metalink?repo=centos-extras-sig-extras-common-$stream\n"
        "gpgcheck=1\n",
        encoding="utf-8",
    )
    res_c = await select_fastest_mirror(
        mirror="auto",
        sources_path=yum_dir,
        probe_fn=pick_ustc,
        distro_id="centos_stream9",
    )
    assert res_c["selected"] == "ustc"
    c_text = centos_repo.read_text(encoding="utf-8")
    assert "#metalink=" in c_text
    assert "gpgcheck=1" in c_text
    assert "baseurl=https://mirrors.ustc.edu.cn/centos-stream/$stream/BaseOS/$basearch/os/" in c_text
    assert "baseurl=https://mirrors.ustc.edu.cn/centos-stream/../SIGs/$stream/extras/$basearch/extras-common/" in c_text

    # Fedora 42 preserves fedora-cisco-openh264.repo and only rewrites matching Fedora sections
    fed_dir = tmp_path / "fed.repos.d"
    fed_dir.mkdir()
    fedora_repo = fed_dir / "fedora.repo"
    fedora_repo.write_text(
        "[fedora]\n"
        "metalink=https://mirrors.fedoraproject.org/metalink?repo=fedora-$releasever\n"
        "#baseurl=http://download.example/pub/fedora/linux/releases/$releasever/Everything/$basearch/os/\n"
        "gpgcheck=1\n",
        encoding="utf-8",
    )
    openh264_repo = fed_dir / "fedora-cisco-openh264.repo"
    openh264_orig = (
        "[fedora-cisco-openh264]\n"
        "metalink=https://mirrors.fedoraproject.org/metalink?repo=fedora-cisco-openh264-$releasever\n"
        "enabled=1\n"
    )
    openh264_repo.write_text(openh264_orig, encoding="utf-8")
    res_f = await select_fastest_mirror(
        mirror="auto",
        sources_path=fed_dir,
        probe_fn=pick_ustc,
        distro_id="fedora42",
    )
    assert res_f["selected"] == "ustc"
    f_text = fedora_repo.read_text(encoding="utf-8")
    assert "#metalink=" in f_text
    assert "baseurl=https://mirrors.ustc.edu.cn/fedora/releases/$releasever/Everything/$basearch/os/" in f_text
    assert openh264_repo.read_text(encoding="utf-8") == openh264_orig


def test_proxy_sync_handles_dnf_conf_alongside_apt_and_profile(tmp_path: Path) -> None:
    apt_conf = tmp_path / "apt.conf"
    profile_sh = tmp_path / "profile.sh"
    dnf_conf = tmp_path / "dnf.conf"
    dnf_conf.write_text("[main]\ngpgcheck=True\n", encoding="utf-8")

    apply_proxy(
        enabled=True,
        port=7890,
        apt_conf_path=apt_conf,
        profile_path=profile_sh,
        dnf_conf_path=dnf_conf,
    )
    assert "proxy=http://10.0.2.2:7890" in dnf_conf.read_text(encoding="utf-8")

    apply_proxy(
        enabled=False,
        apt_conf_path=apt_conf,
        profile_path=profile_sh,
        dnf_conf_path=dnf_conf,
    )
    assert "proxy=" not in dnf_conf.read_text(encoding="utf-8")


async def test_package_catalog_and_install_toolkits_with_fallback() -> None:
    ubuntu_desktop = resolve_packages_for_distro("desktop", "ubuntu2404")
    assert "firefox" in ubuntu_desktop
    assert "firefox-esr" not in ubuntu_desktop

    centos_net = resolve_packages_for_distro("net_core", "centos_stream9")
    assert "nmap-ncat" in centos_net

    async def fake_runner_catalog(cmd: list[str]) -> tuple[int, str, str]:
        if cmd[:2] == ["dpkg-query", "-W"] and len(cmd) == 3:
            return 0, "tcpdump\tinstall ok installed\ntshark\tinstall ok installed\n", ""
        return 1, "", "not installed"

    cat = await get_package_catalog(distro_id="debian13", run_cmd=fake_runner_catalog)
    assert cat["pkg_manager"] == "apt"
    assert len(cat["toolkits"]) == 5

    # Simulate batch apt-get install failing once, then per-package fallback skipping hping3
    recorded: list[list[str]] = []

    async def fake_runner_install(cmd: list[str]) -> tuple[int, str, str]:
        recorded.append(cmd)
        if "install" in cmd and "hping3" in cmd and len(cmd) > 7:
            return 100, "", "Unable to locate package hping3"
        if "install" in cmd and cmd[-1] == "hping3":
            return 100, "", "Unable to locate package hping3"
        return 0, "ok", ""

    res = await install_toolkits(
        ["packet_sec"],
        distro_id="debian13",
        run_cmd=fake_runner_install,
    )
    assert res["exit_code"] == 0
    assert "tcpdump" in res["installed"]
    assert res["skipped"] == ["hping3"]


async def test_packages_http_endpoints_and_fwcfg_credentials(tmp_path: Path) -> None:
    cfg = RuntimeConfig.from_dict(
        {
            "agent_token": "tok",
            "vnc_password": "vnc-secret",
            "rdp_password": "rdp-secret",
            "distro": "fedora42",
        }
    )
    assert cfg.vnc_password == "vnc-secret"
    assert cfg.rdp_password == "rdp-secret"
    assert cfg.distro == "fedora42"

    app = create_app(RuntimeConfig(agent_token="tok", home_root=tmp_path, distro="debian13"))
    async with TestClient(TestServer(app)) as client:
        r_cat = await client.get("/v1/packages/catalog", headers={"Authorization": "Bearer tok"})
        assert r_cat.status == 200
        data = await r_cat.json()
        assert data["distro"] == "debian13"
        assert len(data["toolkits"]) == 5

        r_bad = await client.post(
            "/v1/packages/install",
            headers={"Authorization": "Bearer tok"},
            json={"toolkits": []},
        )
        assert r_bad.status == 400


async def test_btrfs_subvolume_root_resize_and_agent_security_hardening(
    tmp_path: Path,
    monkeypatch,
) -> None:
    import tinsley_agent.app as app_mod

    cmds: list[list[str]] = []

    async def fake_resize_runner(cmd: list[str]) -> tuple[int, str, str]:
        cmds.append(cmd)
        if cmd[:4] == ["findmnt", "-n", "-v", "-o"]:
            return 0, "/dev/vda4[/root]\n", ""
        if cmd[:3] == ["findmnt", "-n", "-o"]:
            return 0, "btrfs\n", ""
        return 0, "", ""

    await ensure_root_resized(run_cmd=fake_resize_runner)
    assert ["growpart", "/dev/vda", "4"] in cmds
    assert ["btrfs", "filesystem", "resize", "max", "/"] in cmds

    # Raw multipart filename path traversal rejection + exec timeout_sec=None + bool port rejection
    home = tmp_path / "home" / "tinsley"
    home.mkdir(parents=True)
    app = create_app(RuntimeConfig(agent_token="tok", home_root=home))
    async with TestClient(TestServer(app)) as client:
        headers = {"Authorization": "Bearer tok"}
        boundary = "----tinsleytestboundary"
        raw_multipart = (
            f"--{boundary}\r\n"
            'Content-Disposition: form-data; name="file"; filename="../.ssh/authorized_keys"\r\n'
            "Content-Type: application/octet-stream\r\n\r\n"
            "ssh-ed25519 AAAA\r\n"
            f"--{boundary}--\r\n"
        ).encode("utf-8")
        r_trav = await client.post(
            "/v1/files/upload",
            headers={**headers, "Content-Type": f"multipart/form-data; boundary={boundary}"},
            data=raw_multipart,
        )
        assert r_trav.status == 403

        r_bool_port = await client.post(
            "/v1/network/proxy",
            headers=headers,
            json={"enabled": True, "port": True},
        )
        assert r_bool_port.status == 400

        r_exec_none = await client.post(
            "/v1/exec",
            headers=headers,
            json={"command": "echo ok", "timeout_sec": None},
        )
        assert r_exec_none.status == 200

        # Simulate POSIX missing guest user -> must fail closed with 503 (never fall back to root)
        monkeypatch.setattr(app_mod, "_is_posix", lambda: True)
        monkeypatch.setattr(app_mod, "get_guest_identity", lambda username="tinsley": None)
        r_fail_closed = await client.post("/v1/exec", headers=headers, json={"command": "id"})
        assert r_fail_closed.status == 503


async def test_custom_packages_validation_search_and_http_endpoints(
    tmp_path: Path,
    monkeypatch,
) -> None:
    import pytest
    import tinsley_agent.app as app_mod
    from tinsley_agent.packages import install_toolkits, search_packages, validate_package_name

    # Validation accepts valid names and rejects flags/shell metacharacters/traversal
    for ok_name in ("g++", "python3.12", "libssl-dev", "Thunar", "htop"):
        assert validate_package_name(ok_name) == ok_name
    for bad_name in ("", "-o", "--force", "foo;rm", "../foo", "a b", "x" * 129):
        with pytest.raises(ValueError):
            validate_package_name(bad_name)

    # Custom-only install passes `--` separator and configures wireshark if requested
    calls: list[list[str]] = []

    async def fake_apt_install(cmd: list[str]) -> tuple[int, str, str]:
        calls.append(cmd)
        return 0, "ok", ""

    res_inst = await install_toolkits(
        [],
        packages=["htop", "ripgrep", "htop"],
        distro_id="debian13",
        run_cmd=fake_apt_install,
        os_release_path=tmp_path / "missing",
        cfg=RuntimeConfig(agent_token="tok", home_root=tmp_path, guest_username="alice"),
    )
    assert res_inst["exit_code"] == 0
    assert res_inst["installed"] == ["htop", "ripgrep"]
    install_cmd = next(c for c in calls if "install" in c)
    assert "--" in install_cmd
    sep_idx = install_cmd.index("--")
    assert install_cmd[sep_idx + 1 :] == ["htop", "ripgrep"]

    # Search apt-cache output and cross-check installed status
    async def fake_apt_search(cmd: list[str]) -> tuple[int, str, str]:
        if cmd[0] == "apt-cache":
            return (
                0,
                "htop-extra - extra widgets\nhtop - interactive processes viewer\n",
                "",
            )
        if cmd[0] == "dpkg-query":
            return 0, "htop\tinstall ok installed\n", ""
        return 0, "", ""

    sr_apt = await search_packages(
        "htop",
        limit=10,
        distro_id="debian13",
        run_cmd=fake_apt_search,
        os_release_path=tmp_path / "missing",
    )
    assert sr_apt["pkg_manager"] == "apt"
    assert sr_apt["results"][0] == {
        "name": "htop",
        "summary": "interactive processes viewer",
        "installed": True,
    }
    assert sr_apt["results"][1]["installed"] is False

    # Search dnf output strips arch suffix
    async def fake_dnf_search(cmd: list[str]) -> tuple[int, str, str]:
        if cmd[0] == "dnf":
            return (
                0,
                "=== Name Exactly Matched: htop ===\nhtop.x86_64 : Interactive process viewer\n",
                "",
            )
        if cmd[0] == "rpm":
            return 0, "bash\n", ""
        return 0, "", ""

    sr_dnf = await search_packages(
        "htop",
        distro_id="fedora42",
        run_cmd=fake_dnf_search,
        os_release_path=tmp_path / "missing",
    )
    assert sr_dnf["pkg_manager"] == "dnf"
    assert sr_dnf["results"][0]["name"] == "htop"
    assert sr_dnf["results"][0]["installed"] is False

    # HTTP endpoints enforce auth & validation
    async def fake_search_ep(**kwargs):
        return {
            "distro": "debian13",
            "pkg_manager": "apt",
            "query": kwargs["query"],
            "results": [{"name": "htop", "summary": "viewer", "installed": False}],
        }

    async def fake_install_ep(**kwargs):
        return {
            "exit_code": 0,
            "installed": kwargs.get("packages") or [],
            "skipped": [],
            "log": "ok",
        }

    monkeypatch.setattr(app_mod, "search_packages", fake_search_ep)
    monkeypatch.setattr(app_mod, "install_toolkits", fake_install_ep)
    app = create_app(RuntimeConfig(agent_token="tok", home_root=tmp_path, distro="debian13"))
    async with TestClient(TestServer(app)) as client:
        headers = {"Authorization": "Bearer tok"}
        assert (await client.get("/v1/packages/search?q=htop")).status == 401
        assert (await client.get("/v1/packages/search?q=", headers=headers)).status == 400
        ok_s = await client.get("/v1/packages/search?q=htop&limit=5", headers=headers)
        assert ok_s.status == 200
        assert (await ok_s.json())["results"][0]["name"] == "htop"

        assert (
            await client.post("/v1/packages/install", headers=headers, json={})
        ).status == 400
        ok_i = await client.post(
            "/v1/packages/install",
            headers=headers,
            json={"toolkits": [], "packages": ["htop"]},
        )
        assert ok_i.status == 200
        assert (await ok_i.json())["installed"] == ["htop"]


async def test_custom_de_package_auto_adds_vnc_xrdp_bridge(tmp_path: Path) -> None:
    from tinsley_agent.packages import install_toolkits, resolve_packages_for_distro

    # Verify per-distro icon & wallpaper packages exist in desktop toolkit
    assert "kali-themes" in resolve_packages_for_distro("desktop", "kali")
    assert "papirus-icon-theme" in resolve_packages_for_distro("desktop", "kali")
    assert "ubuntu-wallpapers" in resolve_packages_for_distro("desktop", "ubuntu2404")
    assert "desktop-base" in resolve_packages_for_distro("desktop", "debian13")
    assert "fedora-backgrounds" in resolve_packages_for_distro("desktop", "fedora42")
    fed_pkgs = resolve_packages_for_distro("desktop", "fedora42")
    assert "google-noto-sans-cjk-vf-fonts" in fed_pkgs
    assert "google-noto-sans-cjk-ttc-fonts" not in fed_pkgs
    centos_pkgs = resolve_packages_for_distro("desktop", "centos_stream9")
    assert "xorg-x11-server-Xorg" in centos_pkgs
    assert "google-noto-sans-cjk-ttc-fonts" in centos_pkgs

    calls: list[list[str]] = []

    async def fake_runner(cmd: list[str]) -> tuple[int, str, str]:
        calls.append(cmd)
        return 0, "ok", ""

    res = await install_toolkits(
        [],
        packages=["gnome-core"],
        distro_id="debian13",
        run_cmd=fake_runner,
        os_release_path=tmp_path / "missing",
        cfg=RuntimeConfig(agent_token="tok", home_root=tmp_path, guest_username="alice"),
    )
    assert res["exit_code"] == 0
    install_cmd = next(c for c in calls if "install" in c)
    assert "gnome-core" in install_cmd
    assert "tigervnc-standalone-server" in install_cmd
    assert "librsvg2-common" in install_cmd
    assert "xrdp" in install_cmd
    assert any(c[:2] == ["systemctl", "disable"] and c[2] == "xrdp" for c in calls)

    # DNF MATE / LXQt session packages trigger DNF bridge with Fedora VF fonts
    dnf_calls: list[list[str]] = []

    async def fake_dnf_runner(cmd: list[str]) -> tuple[int, str, str]:
        dnf_calls.append(cmd)
        return 0, "ok", ""

    await install_toolkits(
        [],
        packages=["mate-session-manager"],
        distro_id="fedora42",
        run_cmd=fake_dnf_runner,
        os_release_path=tmp_path / "missing",
        cfg=RuntimeConfig(agent_token="tok", home_root=tmp_path, guest_username="alice"),
    )
    dnf_install = next(c for c in dnf_calls if "install" in c)
    assert "google-noto-sans-cjk-vf-fonts" in dnf_install
    assert "tigervnc-server-minimal" in dnf_install

    cs_calls: list[list[str]] = []

    async def fake_cs_runner(cmd: list[str]) -> tuple[int, str, str]:
        cs_calls.append(cmd)
        return 0, "ok", ""

    await install_toolkits(
        [],
        packages=["lxqt-session"],
        distro_id="centos_stream9",
        run_cmd=fake_cs_runner,
        os_release_path=tmp_path / "missing",
        cfg=RuntimeConfig(agent_token="tok", home_root=tmp_path, guest_username="alice"),
    )
    cs_install = next(
        c for c in cs_calls if "install" in c and "lxqt-session" in c
    )
    assert "xorg-x11-server-Xorg" in cs_install
    assert "google-noto-sans-cjk-ttc-fonts" in cs_install
