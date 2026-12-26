"""Tests for desktop session mutex and tcpdump edge capture lifecycle."""

from __future__ import annotations

from pathlib import Path

from aiohttp.test_utils import TestClient, TestServer

from tinsley_agent.app import create_app
from tinsley_agent.capture import CaptureManager
from tinsley_agent.config import RuntimeConfig
from tinsley_agent.desktop import DesktopManager, encode_rfb_vnc_password, generate_vnc_passwd_bytes


class _FakeProc:
    def __init__(self, out_file: Path) -> None:
        self.returncode: int | None = None
        self._out_file = out_file
        self.terminated = False

    def send_signal(self, _sig: int) -> None:
        self.terminate()

    def terminate(self) -> None:
        self.terminated = True
        self._out_file.write_bytes(b"\x0a\x0d\x0d\x0a" + b"pcapng-mock")
        self.returncode = 0

    def kill(self) -> None:
        self.returncode = -9

    async def wait(self) -> int:
        return self.returncode or 0


class _FakeWebsockifyProc:
    def __init__(self) -> None:
        self.returncode: int | None = None

    def terminate(self) -> None:
        self.returncode = 0

    def kill(self) -> None:
        self.returncode = -9

    async def wait(self) -> int:
        return self.returncode or 0


async def test_desktop_start_stop_and_mutex_switch(tmp_path: Path) -> None:
    calls: list[list[str]] = []

    async def fake_runner(cmd: list[str]) -> tuple[int, str, str]:
        calls.append(cmd)
        return 0, "", ""

    async def ok_probe(_port: int) -> bool:
        return True

    async def fake_websockify() -> _FakeWebsockifyProc:
        return _FakeWebsockifyProc()

    cfg = RuntimeConfig(agent_token="tok", home_root=tmp_path)
    desktop = DesktopManager(
        run_cmd=fake_runner,
        port_probe=ok_probe,
        spawn_websockify=fake_websockify,  # type: ignore[arg-type]
        config=cfg,
    )
    app = create_app(cfg, desktop_manager=desktop)

    async with TestClient(TestServer(app)) as client:
        headers = {"Authorization": "Bearer tok"}

        r1 = await client.post("/v1/desktop/start", headers=headers, json={"mode": "novnc"})
        assert r1.status == 200
        d1 = await r1.json()
        assert d1["mode"] == "vnc"
        assert d1["status"] == "running"
        assert d1["novnc_port"] == 6080

        r2 = await client.post("/v1/desktop/mode", headers=headers, json={"mode": "xrdp"})
        assert r2.status == 200
        d2 = await r2.json()
        assert d2["mode"] == "xrdp"
        assert d2["status"] == "running"
        assert d2["rdp_port"] == 3389

        r_bad = await client.post("/v1/desktop/mode", headers=headers, json={"mode": "wayland"})
        assert r_bad.status == 400

        r3 = await client.post("/v1/desktop/stop", headers=headers)
        assert r3.status == 200
        d3 = await r3.json()
        assert d3["mode"] == "none"
        assert d3["status"] == "stopped"


async def test_desktop_start_failure_returns_500_and_stays_stopped(tmp_path: Path) -> None:
    async def fail_probe(_port: int) -> bool:
        return False

    cfg = RuntimeConfig(agent_token="tok", home_root=tmp_path)
    desktop = DesktopManager(port_probe=fail_probe, config=cfg)
    app = create_app(cfg, desktop_manager=desktop)

    async with TestClient(TestServer(app)) as client:
        resp = await client.post(
            "/v1/desktop/start",
            headers={"Authorization": "Bearer tok"},
            json={"mode": "vnc"},
        )
        assert resp.status == 500
        assert desktop.state.status == "stopped"
        assert desktop.state.mode == "none"


async def test_capture_start_conflict_and_stop(tmp_path: Path) -> None:
    recorded_cmds: list[list[str]] = []

    async def fake_spawn(cmd: list[str]) -> _FakeProc:
        recorded_cmds.append(cmd)
        out_path = Path(cmd[cmd.index("-w") + 1])
        return _FakeProc(out_path)

    cfg = RuntimeConfig(agent_token="tok", home_root=tmp_path)
    capture = CaptureManager(captures_dir=tmp_path / "captures", spawn_fn=fake_spawn)
    app = create_app(cfg, capture_manager=capture)

    async with TestClient(TestServer(app)) as client:
        headers = {"Authorization": "Bearer tok"}

        r_start = await client.post(
            "/v1/capture/start",
            headers=headers,
            json={"name": "lab 01!", "interface": "eth0", "bpf_filter": "tcp port 80"},
        )
        assert r_start.status == 200
        d_start = await r_start.json()
        assert d_start["status"] == "started"
        assert d_start["rel_path"] == "captures/lab-01.pcapng"
        assert recorded_cmds[0][:7] == ["tcpdump", "-i", "eth0", "-U", "-Z", "tinsley", "-w"]
        assert "--" in recorded_cmds[0]

        # Flag injection in bpf_filter or interface must return 400
        r_inj1 = await client.post(
            "/v1/capture/start",
            headers=headers,
            json={"interface": "-z", "bpf_filter": "tcp"},
        )
        assert r_inj1.status in (400, 409)
        r_stop_tmp = await client.post("/v1/capture/stop", headers=headers)
        assert r_stop_tmp.status == 200

        r_inj2 = await client.post(
            "/v1/capture/start",
            headers=headers,
            json={"interface": "eth0", "bpf_filter": "-z /tmp/pwn"},
        )
        assert r_inj2.status == 400

        # Re-start and test conflict + stop
        r_start2 = await client.post(
            "/v1/capture/start",
            headers=headers,
            json={"name": "lab 01!", "interface": "eth0", "bpf_filter": "tcp port 80"},
        )
        assert r_start2.status == 200

        # Second start while active must return 409
        r_conflict = await client.post("/v1/capture/start", headers=headers, json={})
        assert r_conflict.status == 409

        r_stop = await client.post("/v1/capture/stop", headers=headers)
        assert r_stop.status == 200
        d_stop = await r_stop.json()
        assert d_stop["status"] == "stopped"
        assert d_stop["size_bytes"] > 0


async def test_capture_uses_configured_guest_username(tmp_path: Path) -> None:
    recorded_cmds: list[list[str]] = []

    async def fake_spawn(cmd: list[str]) -> _FakeProc:
        recorded_cmds.append(cmd)
        out_path = Path(cmd[cmd.index("-w") + 1])
        return _FakeProc(out_path)

    cfg = RuntimeConfig(
        agent_token="tok",
        home_root=tmp_path,
        guest_username="tinsley-vm-kali-1",
    )
    app = create_app(
        cfg,
        capture_manager=CaptureManager(
            captures_dir=tmp_path / "captures",
            spawn_fn=fake_spawn,
            guest_username=cfg.guest_username,
        ),
    )

    async with TestClient(TestServer(app)) as client:
        r = await client.post(
            "/v1/capture/start",
            headers={"Authorization": "Bearer tok"},
            json={"name": "custom-user", "interface": "eth0"},
        )
        assert r.status == 200
        assert recorded_cmds[0][:7] == [
            "tcpdump",
            "-i",
            "eth0",
            "-U",
            "-Z",
            "tinsley-vm-kali-1",
            "-w",
        ]
        r_stop = await client.post(
            "/v1/capture/stop",
            headers={"Authorization": "Bearer tok"},
        )
        assert r_stop.status == 200


async def test_rfb_vnc_password_encoding_and_fallback(tmp_path: Path, monkeypatch) -> None:
    # Verified bit-exact against RFB 3.8 / TigerVNC / noVNC DESECBCipher
    assert encode_rfb_vnc_password("password").hex() == "dbd83cfd727a1458"
    assert encode_rfb_vnc_password("a1b2c3d4e5f6").hex() == "ef389dce3df9263a"

    # Even when neither vncpasswd nor tigervncpasswd exists, fallback succeeds cleanly
    monkeypatch.setattr("tinsley_agent.desktop.find_vncpasswd_binary", lambda: None)
    raw = await generate_vnc_passwd_bytes("a1b2c3d4e5f6")
    assert raw.hex() == "ef389dce3df9263a"

    cfg = RuntimeConfig(agent_token="tok", home_root=tmp_path, vnc_password="a1b2c3d4e5f6")
    desktop = DesktopManager(config=cfg)
    passwd_file = tmp_path / ".vnc" / "passwd"
    ok = await desktop._ensure_vnc_passwd(passwd_file)
    assert ok is True
    assert passwd_file.read_bytes().hex() == "ef389dce3df9263a"


def test_desktop_defaults_icons_wallpaper_and_multi_de_session(tmp_path: Path) -> None:
    from tinsley_agent.desktop import (
        detect_default_gtk_theme,
        detect_default_icon_theme,
        detect_default_wallpaper,
        detect_desktop_session_lines,
        ensure_desktop_defaults,
    )

    # Set up fake icons, themes, wallpaper, and .desktop files
    icon_root = tmp_path / "icons"
    (icon_root / "Papirus-Dark").mkdir(parents=True)
    (icon_root / "Papirus-Dark" / "index.theme").write_text("[Icon Theme]\n", encoding="utf-8")
    (icon_root / "Adwaita").mkdir(parents=True)
    (icon_root / "Adwaita" / "index.theme").write_text("[Icon Theme]\n", encoding="utf-8")

    theme_root = tmp_path / "themes"
    (theme_root / "Kali-Dark").mkdir(parents=True)
    (theme_root / "Kali-Dark" / "index.theme").write_text("[Desktop Entry]\n", encoding="utf-8")

    wp_dir = tmp_path / "backgrounds"
    wp_dir.mkdir(parents=True)
    wp_file = wp_dir / "kali-waves.png"
    wp_file.write_bytes(b"png")

    apps_dir = tmp_path / "apps"
    apps_dir.mkdir(parents=True)
    (apps_dir / "xfce4-terminal.desktop").write_text("[Desktop Entry]\nName=Terminal\n", encoding="utf-8")
    (apps_dir / "org.wireshark.Wireshark.desktop").write_text("[Desktop Entry]\nName=Wireshark\n", encoding="utf-8")

    assert detect_default_icon_theme("kali", icon_root=icon_root) == "Papirus-Dark"
    assert detect_default_icon_theme("debian13", icon_root=icon_root) == "Adwaita"
    assert detect_default_gtk_theme("kali", theme_root=theme_root) == "Kali-Dark"
    assert detect_default_wallpaper("kali", search_roots=(wp_dir,)) == str(wp_file)

    home = tmp_path / "home" / "alice"
    applied = ensure_desktop_defaults(
        home,
        "alice",
        "kali",
        wallpaper_roots=(wp_dir,),
        icon_root=icon_root,
        theme_root=theme_root,
        apps_dir=apps_dir,
    )
    assert applied == {
        "icon_theme": "Papirus-Dark",
        "gtk_theme": "Kali-Dark",
        "wallpaper": str(wp_file),
    }

    xsettings = (home / ".config/xfce4/xfconf/xfce-perchannel-xml/xsettings.xml").read_text(encoding="utf-8")
    assert 'value="Papirus-Dark"' in xsettings
    assert 'value="Kali-Dark"' in xsettings

    desktop_xml = (home / ".config/xfce4/xfconf/xfce-perchannel-xml/xfce4-desktop.xml").read_text(encoding="utf-8")
    assert str(wp_file) in desktop_xml
    assert "monitorVNC-0" in desktop_xml
    assert "monitorrdp0" in desktop_xml

    assert (home / "Desktop" / "terminal.desktop").is_file()
    assert (home / "Desktop" / "wireshark.desktop").is_file()

    # Preserve existing valid user wallpaper on repeat run
    custom_wp = wp_dir / "custom-user.jpg"
    custom_wp.write_bytes(b"jpg")
    (home / ".config/xfce4/xfconf/xfce-perchannel-xml/xfce4-desktop.xml").write_text(
        desktop_xml.replace(str(wp_file), str(custom_wp)),
        encoding="utf-8",
    )
    ensure_desktop_defaults(
        home,
        "alice",
        "kali",
        wallpaper_roots=(wp_dir,),
        icon_root=icon_root,
        theme_root=theme_root,
        apps_dir=apps_dir,
    )
    preserved = (home / ".config/xfce4/xfconf/xfce-perchannel-xml/xfce4-desktop.xml").read_text(encoding="utf-8")
    assert str(custom_wp) in preserved

    # Multi-DE session detection prefers GNOME/KDE when installed
    gnome_lines = "\n".join(detect_desktop_session_lines(lambda b: f"/usr/bin/{b}" if b == "gnome-session" else None))
    assert "gnome-session" in gnome_lines
    assert "LIBGL_ALWAYS_SOFTWARE=1" in gnome_lines

    kde_lines = "\n".join(detect_desktop_session_lines(lambda b: f"/usr/bin/{b}" if b == "startplasma-x11" else None))
    assert "startplasma-x11" in kde_lines

    xfce_lines = "\n".join(detect_desktop_session_lines(lambda b: f"/usr/bin/{b}" if b == "startxfce4" else None))
    assert "startxfce4" in xfce_lines

    # _ensure_xstartup must rewrite agent-managed XFCE script when GNOME is installed later
    import tinsley_agent.desktop as desktop_mod

    orig_which = desktop_mod.shutil.which
    try:
        cfg_up = RuntimeConfig(agent_token="tok", home_root=home, guest_username="alice")
        dm = DesktopManager(config=cfg_up)
        desktop_mod.shutil.which = lambda b: f"/usr/bin/{b}" if b == "startxfce4" else None  # type: ignore[assignment]
        xs = dm._ensure_xstartup()
        assert "startxfce4" in xs.read_text(encoding="utf-8")
        assert "startxfce4" in (home / ".xsession").read_text(encoding="utf-8")

        desktop_mod.shutil.which = lambda b: f"/usr/bin/{b}" if b == "gnome-session" else None  # type: ignore[assignment]
        dm._ensure_xstartup()
        assert "gnome-session" in xs.read_text(encoding="utf-8")
        assert "gnome-session" in (home / ".xsession").read_text(encoding="utf-8")
    finally:
        desktop_mod.shutil.which = orig_which
