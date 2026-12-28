"""Session-mutex-protected desktop manager (TigerVNC + websockify vs xrdp)."""

from __future__ import annotations

import asyncio
import contextlib
import logging
import os
import shutil
from dataclasses import dataclass
from pathlib import Path
from typing import Awaitable, Callable

from .config import RuntimeConfig, detect_os_release
from .files import chown_guest
from .pty_shim import get_guest_identity

CommandRunner = Callable[[list[str]], Awaitable[tuple[int, str, str]]]
PortProbe = Callable[[int], Awaitable[bool]]
logger = logging.getLogger("tinsley_agent.desktop")


class DesktopStartError(RuntimeError):
    """Raised when starting a desktop session fails or exits prematurely."""


# Standard FIPS 46-3 DES tables for RFB 3.8 VNC password obfuscation fallback.
_DES_IP = (
    58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4,
    62, 54, 46, 38, 30, 22, 14, 6, 64, 56, 48, 40, 32, 24, 16, 8,
    57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3,
    61, 53, 45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7,
)
_DES_FP = (
    40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31,
    38, 6, 46, 14, 54, 22, 62, 30, 37, 5, 45, 13, 53, 21, 61, 29,
    36, 4, 44, 12, 52, 20, 60, 28, 35, 3, 43, 11, 51, 19, 59, 27,
    34, 2, 42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25,
)
_DES_E = (
    32, 1, 2, 3, 4, 5, 4, 5, 6, 7, 8, 9, 8, 9, 10, 11,
    12, 13, 12, 13, 14, 15, 16, 17, 16, 17, 18, 19, 20, 21, 20, 21,
    22, 23, 24, 25, 24, 25, 26, 27, 28, 29, 28, 29, 30, 31, 32, 1,
)
_DES_P = (
    16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10,
    2, 8, 24, 14, 32, 27, 3, 9, 19, 13, 30, 6, 22, 11, 4, 25,
)
_DES_PC1 = (
    57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18,
    10, 2, 59, 51, 43, 35, 27, 19, 11, 3, 60, 52, 44, 36,
    63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46, 38, 30, 22,
    14, 6, 61, 53, 45, 37, 29, 21, 13, 5, 28, 20, 12, 4,
)
_DES_PC2 = (
    14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10,
    23, 19, 12, 4, 26, 8, 16, 7, 27, 20, 13, 2,
    41, 52, 31, 37, 47, 55, 30, 40, 51, 45, 33, 48,
    44, 49, 39, 56, 34, 53, 46, 42, 50, 36, 29, 32,
)
_DES_SHIFTS = (1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1)
_DES_SBOX = (
    (14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7,
     0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12, 11, 9, 5, 3, 8,
     4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0,
     15, 12, 8, 2, 4, 9, 1, 7, 5, 11, 3, 14, 10, 0, 6, 13),
    (15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10,
     3, 13, 4, 7, 15, 2, 8, 14, 12, 0, 1, 10, 6, 9, 11, 5,
     0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15,
     13, 8, 10, 1, 3, 15, 4, 2, 11, 6, 7, 12, 0, 5, 14, 9),
    (10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8,
     13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5, 14, 12, 11, 15, 1,
     13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7,
     1, 10, 13, 0, 6, 9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12),
    (7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15,
     13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2, 12, 1, 10, 14, 9,
     10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4,
     3, 15, 0, 6, 10, 1, 13, 8, 9, 4, 5, 11, 12, 7, 2, 14),
    (2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9,
     14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15, 10, 3, 9, 8, 6,
     4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14,
     11, 8, 12, 7, 1, 14, 2, 13, 6, 15, 0, 9, 10, 4, 5, 3),
    (12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11,
     10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13, 14, 0, 11, 3, 8,
     9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6,
     4, 3, 2, 12, 9, 5, 15, 10, 11, 14, 1, 7, 6, 0, 8, 13),
    (4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1,
     13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5, 12, 2, 15, 8, 6,
     1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2,
     6, 11, 13, 8, 1, 4, 10, 7, 9, 5, 0, 15, 14, 2, 3, 12),
    (13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7,
     1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6, 11, 0, 14, 9, 2,
     7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8,
     2, 1, 14, 7, 4, 10, 8, 13, 15, 12, 9, 0, 3, 5, 6, 11),
)
# Bit-reversed standard RFB d3des fixed key (0x17,0x52,0x6b,0x06,0x23,0x4e,0x58,0x07).
_RFB_FIXED_KEY = bytes((0xE8, 0x4A, 0xD6, 0x60, 0xC4, 0x72, 0x1A, 0xE0))


def _des_permute(val: int, table: tuple[int, ...], width: int) -> int:
    out = 0
    for pos in table:
        out = (out << 1) | ((val >> (width - pos)) & 1)
    return out


def encode_rfb_vnc_password(password: str) -> bytes:
    """Encode a VNC password into the standard 8-byte RFB/TigerVNC passwd file format."""
    raw = password.encode("utf-8")[:8].ljust(8, b"\x00")
    block = int.from_bytes(raw, "big")
    key = int.from_bytes(_RFB_FIXED_KEY, "big")
    k56 = _des_permute(key, _DES_PC1, 64)
    c = (k56 >> 28) & 0x0FFFFFFF
    d = k56 & 0x0FFFFFFF
    subkeys: list[int] = []
    for sh in _DES_SHIFTS:
        c = ((c << sh) | (c >> (28 - sh))) & 0x0FFFFFFF
        d = ((d << sh) | (d >> (28 - sh))) & 0x0FFFFFFF
        subkeys.append(_des_permute((c << 28) | d, _DES_PC2, 56))
    ip = _des_permute(block, _DES_IP, 64)
    left = (ip >> 32) & 0xFFFFFFFF
    right = ip & 0xFFFFFFFF
    for sk in subkeys:
        er = _des_permute(right, _DES_E, 32) ^ sk
        s_out = 0
        for box_idx in range(8):
            chunk = (er >> (42 - box_idx * 6)) & 0x3F
            row = ((chunk & 0x20) >> 4) | (chunk & 1)
            col = (chunk >> 1) & 0x0F
            s_out = (s_out << 4) | _DES_SBOX[box_idx][row * 16 + col]
        f = _des_permute(s_out, _DES_P, 32)
        left, right = right, left ^ f
    pre = (right << 32) | left
    return _des_permute(pre, _DES_FP, 64).to_bytes(8, "big")


def find_vncpasswd_binary() -> str | None:
    """Locate vncpasswd or tigervncpasswd across PATH and standard /usr/bin paths."""
    for name in ("vncpasswd", "tigervncpasswd"):
        found = shutil.which(name)
        if found:
            return found
    for candidate in ("/usr/bin/vncpasswd", "/usr/bin/tigervncpasswd"):
        if os.path.isfile(candidate) and os.access(candidate, os.X_OK):
            return candidate
    return None


async def generate_vnc_passwd_bytes(password: str) -> bytes:
    """Generate 8-byte VNC passwd file bytes using vncpasswd/tigervncpasswd or pure-Python DES."""
    bin_path = find_vncpasswd_binary()
    if bin_path:
        try:
            proc = await asyncio.create_subprocess_exec(
                bin_path,
                "-f",
                stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.PIPE,
            )
            out, _ = await proc.communicate(f"{password}\n".encode("utf-8"))
            if proc.returncode == 0 and out:
                return out
        except OSError as exc:
            logger.warning("Failed to run %s, using pure-Python RFB DES fallback: %s", bin_path, exc)
    return encode_rfb_vnc_password(password)


async def _default_runner(cmd: list[str]) -> tuple[int, str, str]:
    proc = await asyncio.create_subprocess_exec(
        *cmd,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
    )
    out, err = await proc.communicate()
    return (
        proc.returncode or 0,
        out.decode("utf-8", errors="replace"),
        err.decode("utf-8", errors="replace"),
    )


async def _default_port_probe(port: int) -> bool:
    """Check whether 127.0.0.1:<port> is accepting TCP connections."""
    if os.name != "posix":
        return True
    try:
        _, writer = await asyncio.wait_for(
            asyncio.open_connection("127.0.0.1", port),
            timeout=1.0,
        )
        writer.close()
        with contextlib.suppress(Exception):
            await writer.wait_closed()
        return True
    except Exception:
        return False


_XSTARTUP_MARKER = "# tinsley-vm-xstartup v2"

_WALLPAPER_CANDIDATES: dict[str, tuple[str, ...]] = {
    "kali": (
        "/usr/share/backgrounds/kali/kali-cubes.jpg",
        "/usr/share/backgrounds/kali/kali-cubes-16x9.jpg",
        "/usr/share/backgrounds/kali/kali-waves.png",
        "/usr/share/backgrounds/kali/kali-maze.jpg",
        "/usr/share/backgrounds/kali-16x9/default",
    ),
    "ubuntu2404": (
        "/usr/share/backgrounds/warty-final-ubuntu.png",
        "/usr/share/backgrounds/ubuntu-default-greyscale-wallpaper.png",
    ),
    "debian13": (
        "/usr/share/images/desktop-base/default",
        "/usr/share/images/desktop-base/desktop-background",
    ),
    "fedora42": (
        "/usr/share/backgrounds/default.png",
        "/usr/share/backgrounds/default.jpg",
        "/usr/share/backgrounds/default.jxl",
    ),
    "centos_stream9": (
        "/usr/share/backgrounds/default.png",
        "/usr/share/backgrounds/default.jpg",
    ),
}

_WALLPAPER_GLOB_DIRS: dict[str, tuple[str, ...]] = {
    "kali": (
        "/usr/share/backgrounds/kali",
        "/usr/share/backgrounds/kali-16x9",
        "/usr/share/backgrounds/xfce",
        "/usr/share/images/desktop-base",
    ),
    "ubuntu2404": (
        "/usr/share/backgrounds",
        "/usr/share/backgrounds/xfce",
    ),
    "debian13": (
        "/usr/share/images/desktop-base",
        "/usr/share/desktop-base",
        "/usr/share/backgrounds/xfce",
    ),
    "fedora42": (
        "/usr/share/backgrounds",
        "/usr/share/backgrounds/xfce",
    ),
    "centos_stream9": (
        "/usr/share/backgrounds",
        "/usr/share/backgrounds/xfce",
    ),
}

_ICON_THEME_CANDIDATES: dict[str, tuple[str, ...]] = {
    "kali": (
        "Flat-Remix-Blue-Dark",
        "Flat-Remix-Blue-Light",
        "Papirus-Dark",
        "Papirus",
        "Adwaita",
        "elementary-xfce",
        "Tango",
        "hicolor",
    ),
    "ubuntu2404": (
        "Yaru",
        "Papirus",
        "elementary-xfce",
        "Adwaita",
        "Tango",
        "hicolor",
    ),
    "debian13": (
        "Adwaita",
        "elementary-xfce",
        "Papirus",
        "Tango",
        "gnome",
        "hicolor",
    ),
    "fedora42": (
        "Adwaita",
        "elementary-xfce",
        "Papirus",
        "Tango",
        "gnome",
        "hicolor",
    ),
    "centos_stream9": (
        "Adwaita",
        "elementary-xfce",
        "Papirus",
        "Tango",
        "gnome",
        "hicolor",
    ),
}

_GTK_THEME_CANDIDATES: dict[str, tuple[str, ...]] = {
    "kali": (
        "Kali-Dark",
        "Kali-Light",
        "Greybird",
        "Adwaita",
        "Default",
    ),
    "ubuntu2404": (
        "Yaru",
        "Yaru-dark",
        "Greybird",
        "Adwaita",
        "Default",
    ),
    "debian13": (
        "Greybird",
        "Adwaita",
        "Default",
    ),
    "fedora42": (
        "Adwaita",
        "Greybird",
        "Default",
    ),
    "centos_stream9": (
        "Adwaita",
        "Greybird",
        "Default",
    ),
}

_DEFAULT_DESKTOP_LAUNCHERS: tuple[tuple[str, tuple[str, ...]], ...] = (
    ("terminal.desktop", ("xfce4-terminal.desktop", "org.gnome.Terminal.desktop")),
    ("firefox.desktop", ("firefox-esr.desktop", "firefox.desktop")),
    ("wireshark.desktop", ("org.wireshark.Wireshark.desktop", "wireshark.desktop")),
    ("files.desktop", ("thunar.desktop", "org.gnome.Nautilus.desktop")),
)

_IMAGE_SUFFIXES = (".png", ".jpg", ".jpeg", ".webp", ".svg")


def _xml_attr_escape(val: str) -> str:
    return (
        val.replace("&", "&amp;")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
        .replace('"', "&quot;")
    )


def detect_default_wallpaper(
    distro_id: str,
    *,
    search_roots: tuple[Path, ...] | None = None,
) -> str | None:
    """Return the first existing real distro wallpaper image path, or None."""
    if search_roots is None:
        for cand in _WALLPAPER_CANDIDATES.get(distro_id, ()):
            p = Path(cand)
            if p.is_file():
                return str(p)
        dirs = [Path(d) for d in _WALLPAPER_GLOB_DIRS.get(distro_id, ())]
        dirs.extend(
            [
                Path("/usr/share/backgrounds/xfce"),
                Path("/usr/share/images/desktop-base"),
                Path("/usr/share/backgrounds"),
            ]
        )
    else:
        dirs = list(search_roots)

    seen_dirs: set[str] = set()
    for base in dirs:
        key = str(base)
        if key in seen_dirs or not base.is_dir():
            continue
        seen_dirs.add(key)
        try:
            for item in sorted(base.iterdir()):
                if not item.is_file():
                    continue
                low = item.name.lower()
                if any(low.endswith(ext) for ext in _IMAGE_SUFFIXES) and "lock" not in low:
                    return str(item)
        except OSError:
            continue
    return None


def detect_default_icon_theme(
    distro_id: str,
    *,
    icon_root: Path = Path("/usr/share/icons"),
) -> str:
    """Pick the best installed icon theme directory containing an index.theme file."""
    cands = _ICON_THEME_CANDIDATES.get(
        distro_id, ("Adwaita", "elementary-xfce", "Papirus", "Tango", "hicolor")
    )
    for name in cands:
        if (icon_root / name / "index.theme").is_file():
            return name
    return "Adwaita"


def detect_default_gtk_theme(
    distro_id: str,
    *,
    theme_root: Path = Path("/usr/share/themes"),
) -> str:
    """Pick the best installed GTK theme directory containing an index.theme file."""
    cands = _GTK_THEME_CANDIDATES.get(distro_id, ("Greybird", "Adwaita", "Default"))
    for name in cands:
        if (theme_root / name / "index.theme").is_file():
            return name
    return "Adwaita"


def detect_desktop_session_lines(
    which: Callable[[str], str | None] | None = None,
) -> list[str]:
    """Return shell exec lines for the best installed X11 desktop session."""
    lookup = which or shutil.which
    if lookup("gnome-session"):
        return [
            "export XDG_SESSION_TYPE=x11",
            "export GDK_BACKEND=x11",
            "export LIBGL_ALWAYS_SOFTWARE=1",
            "export GNOME_SHELL_SESSION_MODE=ubuntu 2>/dev/null || true",
            'if command -v dbus-run-session >/dev/null 2>&1; then',
            '  exec dbus-run-session -- gnome-session --session=gnome',
            "fi",
            "exec gnome-session",
        ]
    if lookup("startplasma-x11"):
        return [
            "export XDG_SESSION_TYPE=x11",
            "export LIBGL_ALWAYS_SOFTWARE=1",
            'if command -v dbus-run-session >/dev/null 2>&1; then',
            "  exec dbus-run-session -- startplasma-x11",
            "fi",
            "exec startplasma-x11",
        ]
    if lookup("startxfce4"):
        return [
            'if command -v dbus-launch >/dev/null 2>&1; then',
            "  exec dbus-launch --exit-with-session startxfce4",
            "fi",
            "exec startxfce4",
        ]
    if lookup("mate-session"):
        return [
            'if command -v dbus-run-session >/dev/null 2>&1; then',
            "  exec dbus-run-session -- mate-session",
            "fi",
            "exec mate-session",
        ]
    if lookup("startlxqt"):
        return [
            'if command -v dbus-run-session >/dev/null 2>&1; then',
            "  exec dbus-run-session -- startlxqt",
            "fi",
            "exec startlxqt",
        ]
    return [
        'if command -v dbus-launch >/dev/null 2>&1; then',
        "  exec dbus-launch --exit-with-session startxfce4",
        "fi",
        "exec startxfce4",
    ]


def ensure_desktop_defaults(
    home_root: Path,
    username: str,
    distro_id: str,
    *,
    wallpaper_roots: tuple[Path, ...] | None = None,
    icon_root: Path = Path("/usr/share/icons"),
    theme_root: Path = Path("/usr/share/themes"),
    apps_dir: Path = Path("/usr/share/applications"),
) -> dict[str, str]:
    """Ensure XFCE/GTK icon themes, wallpaper, and launcher shortcuts exist without clobbering user choices."""
    icon_theme = detect_default_icon_theme(distro_id, icon_root=icon_root)
    gtk_theme = detect_default_gtk_theme(distro_id, theme_root=theme_root)
    wallpaper = detect_default_wallpaper(distro_id, search_roots=wallpaper_roots) or ""

    xfconf_dir = home_root / ".config" / "xfce4" / "xfconf" / "xfce-perchannel-xml"
    xfconf_dir.mkdir(parents=True, exist_ok=True)

    # 1. xsettings.xml (theme, icon theme, font antialiasing)
    xsettings_path = xfconf_dir / "xsettings.xml"
    rewrite_xsettings = not xsettings_path.is_file()
    if not rewrite_xsettings:
        try:
            existing = xsettings_path.read_text(encoding="utf-8", errors="replace")
            if 'name="IconThemeName"' not in existing:
                rewrite_xsettings = True
            else:
                # Repair if referencing an uninstalled icon theme
                import re

                m = re.search(
                    r'name="IconThemeName"[^>]*value="([^"]+)"', existing
                )
                if m and not (icon_root / m.group(1) / "index.theme").is_file():
                    rewrite_xsettings = True
        except OSError:
            rewrite_xsettings = True

    if rewrite_xsettings:
        xsettings_xml = (
            '<?xml version="1.0" encoding="UTF-8"?>\n'
            '<channel name="xsettings" version="1.0">\n'
            '  <property name="Net" type="empty">\n'
            f'    <property name="ThemeName" type="string" value="{_xml_attr_escape(gtk_theme)}"/>\n'
            f'    <property name="IconThemeName" type="string" value="{_xml_attr_escape(icon_theme)}"/>\n'
            "  </property>\n"
            '  <property name="Gtk" type="empty">\n'
            '    <property name="FontName" type="string" value="Sans 10"/>\n'
            '    <property name="MonospaceFontName" type="string" value="Monospace 10"/>\n'
            "  </property>\n"
            '  <property name="Xft" type="empty">\n'
            '    <property name="Antialias" type="int" value="1"/>\n'
            '    <property name="Hinting" type="int" value="1"/>\n'
            '    <property name="HintStyle" type="string" value="hintslight"/>\n'
            "  </property>\n"
            "</channel>\n"
        )
        xsettings_path.write_text(xsettings_xml, encoding="utf-8")

    # 2. xfce4-desktop.xml (wallpaper across monitor aliases + Home/Trash icons)
    desktop_xml_path = xfconf_dir / "xfce4-desktop.xml"
    rewrite_desktop = not desktop_xml_path.is_file()
    if not rewrite_desktop and wallpaper:
        try:
            existing_dt = desktop_xml_path.read_text(encoding="utf-8", errors="replace")
            if "last-image" not in existing_dt:
                rewrite_desktop = True
            else:
                import re

                m = re.search(r'name="last-image"[^>]*value="([^"]*)"', existing_dt)
                if m and (not m.group(1) or not Path(m.group(1)).is_file()):
                    rewrite_desktop = True
        except OSError:
            rewrite_desktop = True

    if rewrite_desktop:
        wp_escaped = _xml_attr_escape(wallpaper)
        monitors = ("monitor0", "monitorVNC-0", "monitorrdp0", "monitordefault")
        mon_blocks = "\n".join(
            f'      <property name="{mon}" type="empty">\n'
            '        <property name="workspace0" type="empty">\n'
            '          <property name="color-style" type="int" value="0"/>\n'
            '          <property name="image-style" type="int" value="5"/>\n'
            + (
                f'          <property name="last-image" type="string" value="{wp_escaped}"/>\n'
                if wallpaper
                else ""
            )
            + "        </property>\n"
            "      </property>"
            for mon in monitors
        )
        desktop_xml = (
            '<?xml version="1.0" encoding="UTF-8"?>\n'
            '<channel name="xfce4-desktop" version="1.0">\n'
            '  <property name="backdrop" type="empty">\n'
            '    <property name="screen0" type="empty">\n'
            f"{mon_blocks}\n"
            "    </property>\n"
            "  </property>\n"
            '  <property name="desktop-icons" type="empty">\n'
            '    <property name="icon-size" type="uint" value="42"/>\n'
            '    <property name="file-icons" type="empty">\n'
            '      <property name="show-home" type="bool" value="true"/>\n'
            '      <property name="show-trash" type="bool" value="true"/>\n'
            '      <property name="show-filesystem" type="bool" value="false"/>\n'
            "    </property>\n"
            "  </property>\n"
            "</channel>\n"
        )
        desktop_xml_path.write_text(desktop_xml, encoding="utf-8")

    # 3. xfwm4.xml (window manager theme)
    xfwm_path = xfconf_dir / "xfwm4.xml"
    if not xfwm_path.is_file():
        xfwm_path.write_text(
            '<?xml version="1.0" encoding="UTF-8"?>\n'
            '<channel name="xfwm4" version="1.0">\n'
            '  <property name="general" type="empty">\n'
            '    <property name="theme" type="string" value="Default"/>\n'
            '    <property name="title_font" type="string" value="Sans Bold 9"/>\n'
            '    <property name="use_compositing" type="bool" value="false"/>\n'
            "  </property>\n"
            "</channel>\n",
            encoding="utf-8",
        )

    # 4. GTK 3 settings.ini
    gtk3_dir = home_root / ".config" / "gtk-3.0"
    gtk3_dir.mkdir(parents=True, exist_ok=True)
    gtk3_ini = gtk3_dir / "settings.ini"
    if not gtk3_ini.is_file():
        gtk3_ini.write_text(
            "[Settings]\n"
            f"gtk-theme-name={gtk_theme}\n"
            f"gtk-icon-theme-name={icon_theme}\n"
            "gtk-font-name=Sans 10\n"
            "gtk-application-prefer-dark-theme=false\n",
            encoding="utf-8",
        )

    # 5. Desktop shortcuts (only populate when ~/Desktop has no .desktop files yet)
    desktop_dir = home_root / "Desktop"
    desktop_dir.mkdir(parents=True, exist_ok=True)
    if not list(desktop_dir.glob("*.desktop")):
        for dst_name, src_names in _DEFAULT_DESKTOP_LAUNCHERS:
            for src_name in src_names:
                src = apps_dir / src_name
                if src.is_file():
                    dst = desktop_dir / dst_name
                    try:
                        shutil.copyfile(src, dst)
                        if os.name == "posix":
                            os.chmod(dst, 0o755)
                    except OSError:
                        pass
                    break

    if os.name == "posix":
        chown_guest(home_root / ".config", username, recursive=True)
        chown_guest(desktop_dir, username, recursive=True)

    return {
        "icon_theme": icon_theme,
        "gtk_theme": gtk_theme,
        "wallpaper": wallpaper,
    }


@dataclass
class DesktopState:
    """Current desktop session state."""

    mode: str = "none"  # "none" | "vnc" | "xrdp"
    status: str = "stopped"  # "stopped" | "running"
    vnc_port: int = 5901
    novnc_port: int = 6080
    rdp_port: int = 3389

    def to_dict(self) -> dict[str, object]:
        return {
            "mode": self.mode,
            "status": self.status,
            "vnc_port": self.vnc_port,
            "novnc_port": self.novnc_port,
            "rdp_port": self.rdp_port,
        }


class DesktopManager:
    """Manages VNC+websockify and xrdp mutually exclusively via an asyncio.Lock."""

    def __init__(
        self,
        run_cmd: CommandRunner = _default_runner,
        port_probe: PortProbe = _default_port_probe,
        spawn_websockify: Callable[..., Awaitable[asyncio.subprocess.Process]] | None = None,
        config: RuntimeConfig | None = None,
        vnc_password: str | None = None,
        home_root: Path | None = None,
    ) -> None:
        self._lock: asyncio.Lock | None = None
        self._run_cmd = run_cmd
        self._port_probe = port_probe
        self._spawn_websockify = spawn_websockify
        self._config = config
        self._vnc_password = vnc_password if vnc_password is not None else (config.vnc_password if config else None)
        self._username = config.guest_username if config else "tinsley"
        self._home_root = home_root or (config.home_root if config else Path("/home") / self._username)
        self.state = DesktopState()
        self._websockify_proc: asyncio.subprocess.Process | None = None
        self._xvnc_proc: asyncio.subprocess.Process | None = None
        self._session_proc: asyncio.subprocess.Process | None = None

    async def is_live(self) -> bool:
        """Check whether the currently recorded desktop session is actually alive."""
        if self.state.status != "running" or self.state.mode == "none":
            return False
        if self.state.mode == "vnc":
            if self._websockify_proc is not None and self._websockify_proc.returncode is not None:
                return False
            if self._xvnc_proc is not None and self._xvnc_proc.returncode is not None:
                return False
            vnc_ok = await self._port_probe(self.state.vnc_port)
            novnc_ok = await self._port_probe(self.state.novnc_port)
            return vnc_ok and novnc_ok
        if self.state.mode == "xrdp":
            return await self._port_probe(self.state.rdp_port)
        return False

    def _get_lock(self) -> asyncio.Lock:
        if self._lock is None:
            self._lock = asyncio.Lock()
        return self._lock

    async def refresh_status(self) -> DesktopState:
        """Verify live process/port liveness and reconcile state if crashed."""
        if self._lock is not None and self._lock.locked():
            return self.state
        if self.state.status == "running" and not await self.is_live():
            self.state.status = "stopped"
            self.state.mode = "none"
        return self.state

    async def start(self, mode: str = "vnc") -> DesktopState:
        """Start requested desktop mode, stopping any conflicting session first."""
        normalized = self._normalize_mode(mode)
        if normalized == "none":
            return await self.stop()

        async with self._get_lock():
            if (
                self.state.status == "running"
                and self.state.mode == normalized
                and await self.is_live()
            ):
                return self.state

            # Always stop any active session first to prevent XFCE/DBus/Firefox lock conflicts
            await self._stop_unlocked()

            try:
                if normalized == "vnc":
                    await self._start_vnc()
                elif normalized == "xrdp":
                    await self._start_xrdp()
            except Exception:
                await self._stop_unlocked()
                self.state.mode = "none"
                self.state.status = "stopped"
                raise

            self.state.mode = normalized
            self.state.status = "running"
            return self.state

    async def stop(self) -> DesktopState:
        """Stop all desktop sessions and release memory."""
        async with self._get_lock():
            await self._stop_unlocked()
            self.state.mode = "none"
            self.state.status = "stopped"
            return self.state

    async def switch_mode(self, mode: str) -> DesktopState:
        """Atomically switch between 'none', 'vnc', and 'xrdp'."""
        normalized = self._normalize_mode(mode)
        if normalized == "none":
            return await self.stop()
        return await self.start(normalized)

    @staticmethod
    def _normalize_mode(mode: str) -> str:
        m = mode.strip().lower()
        if m in ("vnc", "novnc"):
            return "vnc"
        if m in ("xrdp", "rdp"):
            return "xrdp"
        if m in ("none", "off", "stop"):
            return "none"
        raise ValueError(f"Unsupported desktop mode: {mode}")

    @staticmethod
    async def _terminate_proc(proc: asyncio.subprocess.Process | None) -> None:
        if proc is None or proc.returncode is not None:
            return
        with contextlib.suppress(ProcessLookupError, OSError):
            proc.terminate()
        try:
            await asyncio.wait_for(proc.wait(), timeout=3.0)
        except asyncio.TimeoutError:
            with contextlib.suppress(ProcessLookupError, OSError):
                proc.kill()
            with contextlib.suppress(Exception):
                await proc.wait()

    async def _stop_unlocked(self) -> None:
        await self._terminate_proc(self._websockify_proc)
        self._websockify_proc = None
        await self._terminate_proc(self._session_proc)
        self._session_proc = None
        await self._terminate_proc(self._xvnc_proc)
        self._xvnc_proc = None

        if os.name == "posix":
            vnc_dir = self._home_root / ".vnc"
            if vnc_dir.is_dir():
                for pid_file in vnc_dir.glob("*:1.pid"):
                    with contextlib.suppress(OSError, ValueError):
                        pid = int(pid_file.read_text(encoding="utf-8").strip())
                        os.kill(pid, 15)
                    with contextlib.suppress(OSError):
                        pid_file.unlink()
            await self._run_cmd(["systemctl", "stop", "xrdp", "xrdp-sesman"])

    async def _wait_for_port(self, port: int, attempts: int = 15) -> bool:
        for _ in range(attempts):
            if await self._port_probe(port):
                return True
            await asyncio.sleep(0.2)
        return False

    async def _ensure_vnc_passwd(self, vnc_passwd_path: Path) -> bool:
        """Ensure VNC password file exists whenever vnc_password is configured."""
        password = self._vnc_password or (self._config.vnc_password if self._config else None)
        if not password:
            return vnc_passwd_path.is_file()
        if any(ch in password for ch in ("\r", "\n", "\x00")):
            raise DesktopStartError("Configured VNC password contains invalid control characters")
        if vnc_passwd_path.is_file() and vnc_passwd_path.stat().st_size >= 8:
            return True
        vnc_passwd_path.parent.mkdir(parents=True, exist_ok=True)
        out = await generate_vnc_passwd_bytes(password)
        vnc_passwd_path.write_bytes(out)
        if os.name == "posix":
            os.chmod(vnc_passwd_path, 0o600)
            chown_guest(vnc_passwd_path.parent, self._username, recursive=True)
        return True

    def _apply_desktop_defaults(self) -> None:
        try:
            distro_id = detect_os_release().get("distro_id", "debian13")
            ensure_desktop_defaults(self._home_root, self._username, distro_id)
        except Exception as exc:
            logger.warning("Failed to apply desktop defaults: %s", exc)

    def _ensure_xstartup(self) -> Path:
        vnc_dir = self._home_root / ".vnc"
        vnc_dir.mkdir(parents=True, exist_ok=True)
        xstartup = vnc_dir / "xstartup"
        session_lines = "\n".join(detect_desktop_session_lines())
        script = (
            "#!/bin/sh\n"
            f"{_XSTARTUP_MARKER}\n"
            "unset SESSION_MANAGER\n"
            "unset DBUS_SESSION_BUS_ADDRESS\n"
            "export XDG_CONFIG_DIRS=/etc/xdg\n"
            f"{session_lines}\n"
        )
        needs_write = not xstartup.is_file()
        if not needs_write:
            try:
                content = xstartup.read_text(encoding="utf-8", errors="replace")
                if _XSTARTUP_MARKER not in content or content != script:
                    needs_write = True
            except OSError:
                needs_write = True
        if needs_write:
            xstartup.write_text(script, encoding="utf-8")
            if os.name == "posix":
                os.chmod(xstartup, 0o755)
                chown_guest(vnc_dir, self._username, recursive=True)

        # Keep ~/.xsession in sync for xrdp parity
        xsession = self._home_root / ".xsession"
        write_xs = not xsession.is_file()
        if not write_xs:
            try:
                xs_content = xsession.read_text(encoding="utf-8", errors="replace")
                if _XSTARTUP_MARKER not in xs_content or xs_content != script:
                    write_xs = True
            except OSError:
                write_xs = True
        if write_xs:
            xsession.write_text(script, encoding="utf-8")
            if os.name == "posix":
                os.chmod(xsession, 0o755)
                chown_guest(xsession, self._username)

        return xstartup

    async def _start_vnc(self) -> None:
        if os.name != "posix" and self._spawn_websockify is None:
            if not await self._port_probe(self.state.vnc_port) or not await self._port_probe(
                self.state.novnc_port
            ):
                raise DesktopStartError("VNC/noVNC ports failed liveness check")
            return

        vnc_passwd_path = self._home_root / ".vnc" / "passwd"
        has_passwd = await self._ensure_vnc_passwd(vnc_passwd_path)
        password = self._vnc_password or (self._config.vnc_password if self._config else None)
        if password and not has_passwd:
            raise DesktopStartError("Refusing insecure VNC startup while vnc_password is configured")

        if os.name == "posix" and self._run_cmd is _default_runner:
            ident = get_guest_identity(self._username)
            if ident is None:
                raise DesktopStartError(
                    f"Cannot start VNC desktop: guest user '{self._username}' does not exist"
                )
            uid, gid, extra_gids, home_dir, _ = ident
            self._apply_desktop_defaults()
            xstartup = self._ensure_xstartup()

            xvnc_bin = shutil.which("Xvnc")
            if not xvnc_bin:
                raise DesktopStartError("Xvnc binary not found; install the desktop toolkit first")

            xvnc_args = [
                xvnc_bin,
                ":1",
                "-geometry",
                "1280x800",
                "-depth",
                "24",
                "-rfbport",
                str(self.state.vnc_port),
                "-localhost",
                "yes",
            ]
            if has_passwd:
                xvnc_args.extend(["-SecurityTypes", "VncAuth", "-PasswordFile", str(vnc_passwd_path)])
            else:
                xvnc_args.extend(["-SecurityTypes", "None", "-I-KNOW-THIS-IS-INSECURE"])

            child_env = {
                k: v
                for k, v in os.environ.items()
                if not k.startswith("TINSLEY_")
            }
            child_env["HOME"] = home_dir
            child_env["USER"] = self._username
            child_env["LOGNAME"] = self._username
            child_env["DISPLAY"] = ":1"

            spawn_kwargs: dict[str, object] = {"cwd": home_dir, "env": child_env}
            if os.geteuid() == 0:
                spawn_kwargs["user"] = uid
                spawn_kwargs["group"] = gid
                spawn_kwargs["extra_groups"] = extra_gids

            try:
                self._xvnc_proc = await asyncio.create_subprocess_exec(
                    *xvnc_args,
                    stdout=asyncio.subprocess.DEVNULL,
                    stderr=asyncio.subprocess.PIPE,
                    **spawn_kwargs,  # type: ignore[arg-type]
                )
            except OSError as exc:
                raise DesktopStartError(f"Failed to start Xvnc: {exc}") from exc

            if not await self._wait_for_port(self.state.vnc_port):
                err_txt = ""
                if self._xvnc_proc.returncode is not None and self._xvnc_proc.stderr is not None:
                    err_txt = (await self._xvnc_proc.stderr.read()).decode("utf-8", errors="replace").strip()
                raise DesktopStartError(err_txt or f"VNC port {self.state.vnc_port} did not become ready")

            try:
                self._session_proc = await asyncio.create_subprocess_exec(
                    str(xstartup),
                    stdout=asyncio.subprocess.DEVNULL,
                    stderr=asyncio.subprocess.DEVNULL,
                    start_new_session=True,
                    **spawn_kwargs,  # type: ignore[arg-type]
                )
            except OSError as exc:
                raise DesktopStartError(f"Failed to start XFCE desktop session: {exc}") from exc
        else:
            # Non-POSIX unit test hook preserving run_cmd validation
            security_flag = (
                f"-SecurityTypes VncAuth -PasswordFile {vnc_passwd_path}"
                if has_passwd
                else "-SecurityTypes None"
            )
            rc, out, err = await self._run_cmd(
                [
                    "Xvnc",
                    ":1",
                    "-geometry",
                    "1280x800",
                    "-depth",
                    "24",
                    security_flag,
                    "-localhost",
                    "yes",
                ]
            )
            if rc != 0:
                detail = (err or out).strip() or f"exit code {rc}"
                raise DesktopStartError(f"Xvnc failed: {detail}")

        try:
            if self._spawn_websockify is not None:
                self._websockify_proc = await self._spawn_websockify()
            else:
                ws_args = ["websockify"]
                if os.path.isdir("/usr/share/novnc"):
                    ws_args.extend(["--web", "/usr/share/novnc"])
                # Bind 0.0.0.0 inside the guest so QEMU SLIRP hostfwd (10.0.2.15:6080) can reach it;
                # host-side exposure remains strictly locked to 127.0.0.1 in QEMU hostfwd args.
                ws_args.extend([f"0.0.0.0:{self.state.novnc_port}", f"127.0.0.1:{self.state.vnc_port}"])
                self._websockify_proc = await asyncio.create_subprocess_exec(
                    *ws_args,
                    stdout=asyncio.subprocess.DEVNULL,
                    stderr=asyncio.subprocess.PIPE,
                )
        except OSError as exc:
            raise DesktopStartError(f"Failed to start websockify: {exc}") from exc

        await asyncio.sleep(0.2)
        if self._websockify_proc.returncode is not None:
            ws_err = ""
            if self._websockify_proc.stderr is not None:
                ws_err = (await self._websockify_proc.stderr.read()).decode("utf-8", errors="replace").strip()
            raise DesktopStartError(
                ws_err or f"websockify exited prematurely with code {self._websockify_proc.returncode}"
            )
        if not await self._wait_for_port(self.state.vnc_port):
            raise DesktopStartError(f"VNC port {self.state.vnc_port} did not become ready")
        if not await self._wait_for_port(self.state.novnc_port):
            raise DesktopStartError(f"noVNC port {self.state.novnc_port} did not become ready")

    async def _start_xrdp(self) -> None:
        if os.name == "posix":
            self._apply_desktop_defaults()
            self._ensure_xstartup()
            rc, out, err = await self._run_cmd(
                ["systemctl", "start", "xrdp-sesman", "xrdp"]
            )
            if rc != 0:
                detail = (err or out).strip() or f"exit code {rc}"
                raise DesktopStartError(f"xrdp failed to start: {detail}")

        if not await self._wait_for_port(self.state.rdp_port):
            raise DesktopStartError(f"RDP port {self.state.rdp_port} did not become ready")
