"""First-boot and runtime provisioning for ntscvm-agent."""

from __future__ import annotations

import asyncio
import logging
import os
import shutil
from pathlib import Path
from typing import Awaitable, Callable

from .apt_mirror import select_fastest_mirror
from .config import RuntimeConfig
from .desktop import generate_vnc_passwd_bytes
from .files import chown_ntsc
from .proxy import apply_proxy

logger = logging.getLogger("ntscvm_agent.bootstrap")

CommandRunner = Callable[[list[str]], Awaitable[tuple[int, str, str]]]


async def default_run_cmd(cmd: list[str]) -> tuple[int, str, str]:
    """Run a system command asynchronously and capture exit code, stdout, stderr."""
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


async def ensure_home_disk(
    cfg: RuntimeConfig,
    run_cmd: CommandRunner = default_run_cmd,
) -> bool:
    """Format (on first boot) and mount /dev/vdb to /home, then initialize /home/ntsc."""
    if os.name != "posix":
        cfg.home_root.mkdir(parents=True, exist_ok=True)
        (cfg.home_root / "captures").mkdir(parents=True, exist_ok=True)
        return False

    device = cfg.home_device
    mount_point = cfg.home_mount

    if Path(device).exists():
        rc, _, _ = await run_cmd(["mountpoint", "-q", str(mount_point)])
        if rc != 0:
            blkid_rc, blkid_out, _ = await run_cmd(["blkid", "-o", "value", "-s", "TYPE", device])
            if blkid_rc != 0 or not blkid_out.strip():
                logger.info("Formatting %s as ext4 for /home", device)
                await run_cmd(["mkfs.ext4", "-F", "-L", "ntscvm-home", device])

            mount_point.mkdir(parents=True, exist_ok=True)
            mount_rc, _, mount_err = await run_cmd(["mount", device, str(mount_point)])
            if mount_rc != 0:
                logger.warning("Failed to mount %s: %s", device, mount_err)

    # Initialize /home/ntsc from /etc/skel if needed
    first_init = not cfg.home_root.exists() or not (cfg.home_root / ".bashrc").exists()
    cfg.home_root.mkdir(parents=True, exist_ok=True)
    (cfg.home_root / "captures").mkdir(parents=True, exist_ok=True)
    (cfg.home_root / "Desktop").mkdir(parents=True, exist_ok=True)

    skel = Path("/etc/skel")
    if first_init and skel.is_dir():
        for item in skel.iterdir():
            dest = cfg.home_root / item.name
            if item.is_dir():
                shutil.copytree(item, dest, dirs_exist_ok=True)
            elif not dest.exists():
                shutil.copy2(item, dest)
    else:
        skel_desktop = skel / "Desktop"
        if skel_desktop.is_dir():
            for desktop_file in skel_desktop.glob("*.desktop"):
                dest = cfg.home_root / "Desktop" / desktop_file.name
                if not dest.exists():
                    shutil.copy2(desktop_file, dest)
                    chown_ntsc(dest)

    chown_ntsc(cfg.home_root, recursive=first_init)
    chown_ntsc(cfg.home_root / "captures")
    chown_ntsc(cfg.home_root / "Desktop")
    if shutil.which("restorecon"):
        if first_init:
            await run_cmd(["restorecon", "-RF", str(cfg.home_mount)])
        await run_cmd(["restorecon", "-RF", str(cfg.home_root)])
    return True


async def ensure_root_resized(run_cmd: CommandRunner = default_run_cmd) -> None:
    """Expand root partition and ext4/xfs/btrfs filesystem idempotently."""
    if os.name != "posix" and run_cmd is default_run_cmd:
        return
    rc, out, _ = await run_cmd(["findmnt", "-n", "-v", "-o", "SOURCE", "/"])
    raw_dev = out.strip() if rc == 0 else ""
    root_dev = raw_dev.split("[", 1)[0].strip()
    if not root_dev.startswith("/dev/"):
        return

    # e.g. /dev/vda1 -> disk /dev/vda, part 1 (or /dev/nvme0n1p1 -> /dev/nvme0n1, 1)
    disk = root_dev.rstrip("0123456789")
    part = root_dev[len(disk) :]
    if disk.endswith("p") and len(disk) >= 2 and disk[-2].isdigit():
        disk = disk[:-1]
    if disk and part.isdigit():
        await run_cmd(["growpart", disk, part])

    fs_rc, fs_out, _ = await run_cmd(["findmnt", "-n", "-o", "FSTYPE", "/"])
    fstype = fs_out.strip().lower() if fs_rc == 0 else "ext4"
    if fstype == "xfs":
        await run_cmd(["xfs_growfs", "/"])
    elif fstype == "btrfs":
        await run_cmd(["btrfs", "filesystem", "resize", "max", "/"])
    else:
        await run_cmd(["resize2fs", root_dev])


_CTL_LINE_CHARS = ("\r", "\n", "\x00", "\u0085", "\u2028", "\u2029")
_MANAGED_SSH_START = "# >>> ntscvm-managed-keys"
_MANAGED_SSH_END = "# <<< ntscvm-managed-keys"


def _has_control_newline(value: str) -> bool:
    return any(ch in value for ch in _CTL_LINE_CHARS)


def configure_ssh_authorized_keys(cfg: RuntimeConfig) -> Path | None:
    """Write fw_cfg SSH public keys to /home/ntsc/.ssh/authorized_keys in a managed block."""
    if not cfg.ssh_public_keys:
        return None

    clean_keys = [
        k.strip()
        for k in cfg.ssh_public_keys
        if k.strip() and not _has_control_newline(k.strip())
    ]
    if not clean_keys:
        return None

    ssh_dir = cfg.home_root / ".ssh"
    ssh_dir.mkdir(parents=True, exist_ok=True)
    auth_keys_path = ssh_dir / "authorized_keys"

    existing: list[str] = []
    if auth_keys_path.is_file():
        existing = [
            line.strip()
            for line in auth_keys_path.read_text(encoding="utf-8", errors="replace").splitlines()
            if line.strip() and line.strip() not in (_MANAGED_SSH_START, _MANAGED_SSH_END)
        ]

    merged = list(dict.fromkeys([*existing, *clean_keys]))
    auth_keys_path.write_text("\n".join(merged) + "\n", encoding="utf-8")

    if os.name == "posix":
        os.chmod(ssh_dir, 0o700)
        os.chmod(auth_keys_path, 0o600)
        chown_ntsc(ssh_dir, recursive=True)
        if shutil.which("restorecon"):
            import subprocess

            subprocess.run(["restorecon", "-RF", str(ssh_dir)], check=False)

    return auth_keys_path


async def configure_desktop_credentials(
    cfg: RuntimeConfig,
    run_cmd: CommandRunner = default_run_cmd,
) -> None:
    """Apply per-install VNC/RDP passwords injected via fw_cfg when running on POSIX."""
    if os.name != "posix" and run_cmd is default_run_cmd:
        return

    if cfg.rdp_password and not _has_control_newline(cfg.rdp_password) and shutil.which("chpasswd"):
        proc = await asyncio.create_subprocess_exec(
            "chpasswd",
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
        )
        await proc.communicate(f"ntsc:{cfg.rdp_password}\n".encode("utf-8"))

    if cfg.vnc_password and not _has_control_newline(cfg.vnc_password):
        vnc_dir = cfg.home_root / ".vnc"
        vnc_dir.mkdir(parents=True, exist_ok=True)
        passwd_path = vnc_dir / "passwd"
        out = await generate_vnc_passwd_bytes(cfg.vnc_password)
        if out:
            passwd_path.write_bytes(out)
            os.chmod(passwd_path, 0o600)
            chown_ntsc(vnc_dir, recursive=True)
            if shutil.which("restorecon"):
                await run_cmd(["restorecon", "-RF", str(vnc_dir)])


async def ensure_first_boot_apt_mirror(cfg: RuntimeConfig) -> None:
    """Run idempotent package mirror selection on first boot."""
    if not cfg.auto_apt_mirror:
        return
    marker = cfg.state_dir / "apt-mirror.done"
    if marker.exists():
        return
    try:
        await select_fastest_mirror(
            mirror="auto",
            distro_id=cfg.distro or None,
        )
        cfg.state_dir.mkdir(parents=True, exist_ok=True)
        marker.write_text("done\n", encoding="utf-8")
    except Exception as exc:
        logger.warning("First-boot mirror selection skipped: %s", exc)


async def bootstrap_guest(
    cfg: RuntimeConfig,
    run_cmd: CommandRunner = default_run_cmd,
    *,
    run_apt_mirror: bool = True,
) -> None:
    """Execute idempotent startup provisioning steps."""
    await ensure_home_disk(cfg, run_cmd=run_cmd)
    resize_marker = cfg.state_dir / "root-resized.done"
    if not (os.name == "posix" and run_cmd is default_run_cmd and resize_marker.exists()):
        await ensure_root_resized(run_cmd=run_cmd)
        if os.name == "posix" and run_cmd is default_run_cmd:
            try:
                cfg.state_dir.mkdir(parents=True, exist_ok=True)
                resize_marker.write_text("done\n", encoding="utf-8")
            except OSError:
                pass
    configure_ssh_authorized_keys(cfg)
    await configure_desktop_credentials(cfg, run_cmd=run_cmd)

    proxy_enabled = cfg.host_proxy_port is not None and cfg.host_proxy_port > 0
    apply_proxy(
        enabled=proxy_enabled,
        port=cfg.host_proxy_port if proxy_enabled else None,
        apt_conf_path=cfg.apt_proxy_conf_path,
        profile_path=cfg.profile_proxy_path,
        dnf_conf_path=cfg.dnf_conf_path,
    )

    if run_apt_mirror:
        await ensure_first_boot_apt_mirror(cfg)
