"""aiohttp application and HTTP/WebSocket route handlers for tinsley-agent."""

from __future__ import annotations

import asyncio
import contextlib
import json
import logging
import math
import os
import re
import signal
from pathlib import Path
from typing import Any

from aiohttp import WSMsgType, web

from .apt_mirror import ProbeFn, select_fastest_mirror
from .auth import create_auth_middleware
from .bootstrap import (
    bootstrap_guest,
    detect_shell_status,
    ensure_first_boot_apt_mirror,
    setup_zsh_shell,
)
from .capture import CaptureManager
from .channel import AgentChannelServer, DEFAULT_VIRTIO_PORT_PATH
from .config import RuntimeConfig, detect_os_release
from .desktop import DesktopManager, DesktopStartError
from .files import (
    PathTraversalError,
    UploadTooLargeError,
    list_directory,
    resolve_safe_path,
    sanitize_upload_filename,
    stream_uploaded_part,
    write_uploaded_file,
)
from .metrics import MetricsCollector
from .packages import get_package_catalog, install_toolkits, search_packages
from .proxy import apply_proxy
from .pty_shim import (
    ALLOWED_SHELLS,
    GuestUserUnavailableError,
    clamp_dimensions,
    get_guest_identity,
    spawn_pty_shell,
)

logger = logging.getLogger("tinsley_agent.app")

KEY_CFG = web.AppKey("cfg", RuntimeConfig)
KEY_DESKTOP = web.AppKey("desktop", DesktopManager)
KEY_CAPTURE = web.AppKey("capture", CaptureManager)
KEY_METRICS = web.AppKey("metrics", MetricsCollector)
KEY_MIRROR_PROBE = web.AppKey("mirror_probe_fn", Any)
KEY_READY = web.AppKey("ready", bool)
KEY_BG_TASKS = web.AppKey("bg_tasks", set)
KEY_PTYS = web.AppKey("active_ptys", set)
KEY_SHELL_LOCK = web.AppKey("shell_setup_lock", Any)
MAX_EXEC_OUTPUT_BYTES = 1024 * 1024


def _is_posix() -> bool:
    return os.name == "posix"


def _resolve_active_display(desktop: DesktopManager) -> str:
    """Detect active X11 DISPLAY for tinsley desktop sessions (VNC :1 or xrdp :10+)."""
    if desktop.state.mode == "vnc":
        return ":1"
    if desktop.state.mode == "xrdp":
        x11_dir = Path("/tmp/.X11-unix")
        if x11_dir.is_dir():
            for sock in sorted(x11_dir.iterdir()):
                if sock.name.startswith("X") and sock.name[1:].isdigit():
                    num = int(sock.name[1:])
                    if num >= 10:
                        return f":{num}"
        return ":10"
    return ":1"


def create_app(
    cfg: RuntimeConfig,
    *,
    desktop_manager: DesktopManager | None = None,
    capture_manager: CaptureManager | None = None,
    metrics: MetricsCollector | None = None,
    mirror_probe_fn: ProbeFn | None = None,
    run_bootstrap: bool = False,
    enable_channel: bool | None = None,
    channel_path: str | Path = DEFAULT_VIRTIO_PORT_PATH,
) -> web.Application:
    """Create and configure the tinsley-agent aiohttp Application."""
    app = web.Application(
        middlewares=[create_auth_middleware(cfg.agent_token)],
        client_max_size=256 * 1024 * 1024,
    )

    desktop = desktop_manager or DesktopManager(config=cfg)
    capture = capture_manager or CaptureManager(
        captures_dir=cfg.home_root / "captures",
        sys_net_root=cfg.sys_net_root,
        guest_username=cfg.guest_username,
    )
    collector = metrics or MetricsCollector(
        proc_root=cfg.proc_root,
        sys_net_root=cfg.sys_net_root,
        home_root=cfg.home_root,
    )

    app[KEY_CFG] = cfg
    app[KEY_DESKTOP] = desktop
    app[KEY_CAPTURE] = capture
    app[KEY_METRICS] = collector
    app[KEY_MIRROR_PROBE] = mirror_probe_fn
    app[KEY_READY] = not run_bootstrap
    app[KEY_BG_TASKS] = set()
    app[KEY_PTYS] = set()
    app[KEY_SHELL_LOCK] = None

    channel_enabled = run_bootstrap if enable_channel is None else enable_channel

    def _spawn_channel_task(application: web.Application) -> None:
        server = AgentChannelServer(
            expected_token=cfg.agent_token,
            health_builder=lambda: build_healthz_payload(application),
            device_path=channel_path,
        )
        ch_task = asyncio.create_task(server.run())
        application[KEY_BG_TASKS].add(ch_task)
        ch_task.add_done_callback(application[KEY_BG_TASKS].discard)

    if run_bootstrap:
        async def _on_startup(application: web.Application) -> None:
            await bootstrap_guest(cfg, run_apt_mirror=False)
            if cfg.desktop_mode in ("vnc", "novnc", "rdp", "xrdp"):
                try:
                    await desktop.start(cfg.desktop_mode)
                except Exception as exc:
                    logger.warning("Initial desktop start skipped: %s", exc)
            application[KEY_READY] = True
            if channel_enabled:
                _spawn_channel_task(application)
            # Run first-boot mirror probe in background so /v1/healthz is never stalled
            if cfg.network_mode != "sandbox":
                bg_task = asyncio.create_task(ensure_first_boot_apt_mirror(cfg))
                application[KEY_BG_TASKS].add(bg_task)
                bg_task.add_done_callback(application[KEY_BG_TASKS].discard)

        app.on_startup.append(_on_startup)
    elif channel_enabled:
        async def _on_startup_channel(application: web.Application) -> None:
            _spawn_channel_task(application)

        app.on_startup.append(_on_startup_channel)

    async def _on_cleanup(application: web.Application) -> None:
        for task in list(application[KEY_BG_TASKS]):
            task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await task
        for sess in list(application[KEY_PTYS]):
            with contextlib.suppress(Exception):
                await sess.close()
        application[KEY_PTYS].clear()
        if desktop.state.status != "stopped":
            with contextlib.suppress(Exception):
                await desktop.stop()
        if capture.status().get("active"):
            with contextlib.suppress(Exception):
                await capture.stop()

    app.on_cleanup.append(_on_cleanup)

    # --- Routes ---
    app.router.add_get("/v1/healthz", handle_healthz)
    app.router.add_get("/v1/pty", handle_pty_ws)
    app.router.add_post("/v1/exec", handle_exec)
    app.router.add_post("/v1/desktop/start", handle_desktop_start)
    app.router.add_post("/v1/desktop/stop", handle_desktop_stop)
    app.router.add_post("/v1/desktop/mode", handle_desktop_mode)
    app.router.add_post("/v1/apt/mirror", handle_apt_mirror)
    app.router.add_post("/v1/network/proxy", handle_network_proxy)
    app.router.add_get("/v1/files", handle_files_list)
    app.router.add_post("/v1/files/upload", handle_files_upload)
    app.router.add_get("/v1/files/download", handle_files_download)
    app.router.add_post("/v1/capture/start", handle_capture_start)
    app.router.add_post("/v1/capture/stop", handle_capture_stop)
    app.router.add_get("/v1/packages/catalog", handle_packages_catalog)
    app.router.add_get("/v1/packages/search", handle_packages_search)
    app.router.add_post("/v1/packages/install", handle_packages_install)
    app.router.add_post("/v1/credentials/root", handle_set_root_password)
    app.router.add_post("/v1/shell/setup-zsh", handle_setup_zsh)

    return app


async def _read_json_or_empty(request: web.Request) -> dict[str, Any]:
    if not request.can_read_body:
        return {}
    raw = await request.read()
    if not raw.strip():
        return {}
    try:
        data = json.loads(raw.decode("utf-8"))
        return data if isinstance(data, dict) else {}
    except json.JSONDecodeError as exc:
        raise web.HTTPBadRequest(
            text=json.dumps({"error": "invalid_json", "message": str(exc)}),
            content_type="application/json",
        )


async def build_healthz_payload(application: web.Application) -> dict[str, Any]:
    """Build the canonical ``/v1/healthz`` JSON payload shared with the push channel."""
    collector: MetricsCollector = application[KEY_METRICS]
    desktop: DesktopManager = application[KEY_DESKTOP]
    capture: CaptureManager = application[KEY_CAPTURE]
    cfg: RuntimeConfig = application[KEY_CFG]
    await desktop.refresh_status()
    return {
        "ready": bool(application[KEY_READY]),
        "distro": cfg.distro or detect_os_release()["distro_id"],
        "uptime_sec": collector.uptime_sec(),
        "cpu_percent": collector.read_cpu_percent(),
        "memory": collector.read_memory(),
        "disk": collector.read_disk(),
        "network": collector.read_net_counters(),
        "desktop": desktop.state.to_dict(),
        "capture": capture.status(),
        "shell": detect_shell_status(cfg.home_root),
        "listening_ports": collector.discover_listening_ports(),
    }


async def handle_healthz(request: web.Request) -> web.Response:
    return web.json_response(await build_healthz_payload(request.app))


async def handle_pty_ws(request: web.Request) -> web.WebSocketResponse:
    try:
        raw_cols = int(request.query.get("cols", "80"))
        raw_rows = int(request.query.get("rows", "24"))
    except ValueError:
        return web.json_response(
            {"error": "bad_request", "message": "Invalid cols or rows query parameter"},
            status=400,
        )
    cols, rows = clamp_dimensions(raw_cols, raw_rows)

    raw_shell = request.query.get("shell")
    requested_shell: str | None = None
    if raw_shell is not None and raw_shell.strip() != "":
        candidate = raw_shell.strip().lower()
        if candidate not in ALLOWED_SHELLS:
            return web.json_response(
                {
                    "error": "bad_request",
                    "message": f"Invalid shell '{raw_shell}'; allowed: {', '.join(ALLOWED_SHELLS)}",
                },
                status=400,
            )
        requested_shell = candidate

    cfg: RuntimeConfig = request.app[KEY_CFG]
    user = cfg.guest_username or "tinsley"
    if _is_posix() and get_guest_identity(user) is None:
        return web.json_response(
            {"error": "guest_user_unavailable", "message": f"Guest user '{user}' is missing"},
            status=503,
        )

    ws = web.WebSocketResponse(heartbeat=30.0)
    await ws.prepare(request)

    try:
        session = await spawn_pty_shell(
            cols=cols,
            rows=rows,
            username=user,
            shell=requested_shell,
        )
    except GuestUserUnavailableError as exc:
        await ws.close(code=1011, message=str(exc).encode("utf-8"))
        return ws
    request.app[KEY_PTYS].add(session)

    async def _pump_pty_to_ws() -> None:
        try:
            while True:
                data = await session.read(4096)
                if not data:
                    break
                await ws.send_bytes(data)
        except (asyncio.CancelledError, ConnectionResetError):
            pass
        finally:
            if not ws.closed:
                await ws.close()

    reader_task = asyncio.create_task(_pump_pty_to_ws())
    try:
        async for msg in ws:
            if msg.type == WSMsgType.BINARY:
                await session.write(msg.data)
            elif msg.type == WSMsgType.TEXT:
                raw_text = msg.data
                handled_control = False
                if raw_text.startswith("{"):
                    try:
                        ctrl = json.loads(raw_text)
                        if isinstance(ctrl, dict) and ctrl.get("type") == "resize":
                            new_cols, new_rows = clamp_dimensions(
                                int(ctrl.get("cols", cols)),
                                int(ctrl.get("rows", rows)),
                            )
                            session.resize(new_cols, new_rows)
                            handled_control = True
                    except (json.JSONDecodeError, TypeError, ValueError):
                        pass
                if not handled_control:
                    await session.write(raw_text.encode("utf-8"))
            elif msg.type in (WSMsgType.ERROR, WSMsgType.CLOSE):
                break
    finally:
        request.app[KEY_PTYS].discard(session)
        reader_task.cancel()
        with contextlib.suppress(asyncio.CancelledError):
            await reader_task
        await session.close()

    return ws


async def handle_exec(request: web.Request) -> web.Response:
    body = await _read_json_or_empty(request)
    command = body.get("command") or body.get("cmd")
    if not command or not isinstance(command, str):
        return web.json_response(
            {"error": "bad_request", "message": "Field 'command' is required"},
            status=400,
        )

    raw_timeout = body.get("timeout_sec", 30.0)
    if raw_timeout is None:
        timeout_sec = 30.0
    elif isinstance(raw_timeout, bool):
        return web.json_response(
            {"error": "bad_request", "message": "Field 'timeout_sec' must be a positive number"},
            status=400,
        )
    else:
        try:
            timeout_sec = float(raw_timeout)
        except (TypeError, ValueError):
            return web.json_response(
                {"error": "bad_request", "message": "Invalid 'timeout_sec' value"},
                status=400,
            )
        if not math.isfinite(timeout_sec) or timeout_sec <= 0.0 or timeout_sec > 3600.0:
            return web.json_response(
                {"error": "bad_request", "message": "'timeout_sec' must be in (0, 3600]"},
                status=400,
            )

    cwd = body.get("cwd")
    cfg: RuntimeConfig = request.app[KEY_CFG]
    desktop: DesktopManager = request.app[KEY_DESKTOP]
    if cwd is not None:
        if not isinstance(cwd, str) or not cwd.strip():
            return web.json_response(
                {"error": "bad_request", "message": "Field 'cwd' must be a non-empty string"},
                status=400,
            )
        try:
            resolved_cwd = resolve_safe_path(cfg.home_root, cwd, guest_username=cfg.guest_username)
        except PathTraversalError as exc:
            return web.json_response({"error": "forbidden", "message": str(exc)}, status=403)
        if not resolved_cwd.is_dir():
            return web.json_response(
                {"error": "bad_request", "message": f"Working directory does not exist: {cwd}"},
                status=400,
            )
        work_dir: str | None = str(resolved_cwd)
    else:
        work_dir = str(cfg.home_root) if cfg.home_root.is_dir() else None

    env = {k: v for k, v in os.environ.items() if not k.startswith("TINSLEY_")}
    env.setdefault("DISPLAY", _resolve_active_display(desktop))
    kwargs: dict[str, Any] = {}

    if _is_posix():
        user = cfg.guest_username or "tinsley"
        kwargs["start_new_session"] = True
        ident = get_guest_identity(user)
        if ident is None:
            return web.json_response(
                {"error": "guest_user_unavailable", "message": f"Guest user '{user}' does not exist"},
                status=503,
            )
        uid, gid, extra_gids, home_dir, shell = ident
        env["HOME"] = home_dir
        env["USER"] = user
        env["LOGNAME"] = user
        env["SHELL"] = shell
        if os.geteuid() == 0:
            kwargs["user"] = uid
            kwargs["group"] = gid
            kwargs["extra_groups"] = extra_gids

    proc = await asyncio.create_subprocess_shell(
        command,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
        cwd=work_dir,
        env=env,
        **kwargs,
    )
    timed_out = False
    try:
        stdout_b, stderr_b = await asyncio.wait_for(proc.communicate(), timeout=timeout_sec)
    except asyncio.TimeoutError:
        timed_out = True
        if os.name == "posix":
            with contextlib.suppress(ProcessLookupError, OSError):
                os.killpg(proc.pid, signal.SIGKILL)
        else:
            proc.kill()
        try:
            stdout_b, stderr_b = await asyncio.wait_for(proc.communicate(), timeout=5.0)
        except asyncio.TimeoutError:
            stdout_b, stderr_b = b"", b""

    return web.json_response(
        {
            "exit_code": proc.returncode if proc.returncode is not None else -1,
            "stdout": stdout_b[:MAX_EXEC_OUTPUT_BYTES].decode("utf-8", errors="replace"),
            "stderr": stderr_b[:MAX_EXEC_OUTPUT_BYTES].decode("utf-8", errors="replace"),
            "timed_out": timed_out,
        }
    )


async def handle_desktop_start(request: web.Request) -> web.Response:
    body = await _read_json_or_empty(request)
    mode = str(body.get("mode", "vnc"))
    desktop: DesktopManager = request.app[KEY_DESKTOP]
    try:
        state = await desktop.start(mode)
    except ValueError as exc:
        return web.json_response({"error": "bad_request", "message": str(exc)}, status=400)
    except DesktopStartError as exc:
        return web.json_response({"error": "desktop_start_failed", "message": str(exc)}, status=500)
    return web.json_response(state.to_dict())


async def handle_desktop_stop(request: web.Request) -> web.Response:
    desktop: DesktopManager = request.app[KEY_DESKTOP]
    state = await desktop.stop()
    return web.json_response(state.to_dict())


async def handle_desktop_mode(request: web.Request) -> web.Response:
    body = await _read_json_or_empty(request)
    mode = body.get("mode")
    if not mode or not isinstance(mode, str):
        return web.json_response(
            {"error": "bad_request", "message": "Field 'mode' is required"},
            status=400,
        )
    desktop: DesktopManager = request.app[KEY_DESKTOP]
    try:
        state = await desktop.switch_mode(mode)
    except ValueError as exc:
        return web.json_response({"error": "bad_request", "message": str(exc)}, status=400)
    except DesktopStartError as exc:
        return web.json_response({"error": "desktop_start_failed", "message": str(exc)}, status=500)
    return web.json_response(state.to_dict())


async def handle_apt_mirror(request: web.Request) -> web.Response:
    body = await _read_json_or_empty(request)
    mirror = str(body.get("mirror", "auto"))
    cfg: RuntimeConfig = request.app[KEY_CFG]
    probe_fn: ProbeFn | None = request.app[KEY_MIRROR_PROBE]
    explicit_sources = (
        cfg.apt_sources_path
        if cfg.apt_sources_path != Path("/etc/apt/sources.list.d/debian.sources")
        else None
    )
    try:
        result = await select_fastest_mirror(
            mirror=mirror,
            sources_path=explicit_sources,
            probe_fn=probe_fn,
            distro_id=cfg.distro or None,
        )
    except ValueError as exc:
        return web.json_response({"error": "bad_request", "message": str(exc)}, status=400)
    return web.json_response(result)


async def handle_network_proxy(request: web.Request) -> web.Response:
    body = await _read_json_or_empty(request)
    enabled = bool(body.get("enabled", False))
    port = body.get("port") if "port" in body else body.get("host_port")
    if isinstance(port, bool):
        return web.json_response(
            {"error": "bad_request", "message": "Field 'port' cannot be a boolean"},
            status=400,
        )
    cfg: RuntimeConfig = request.app[KEY_CFG]
    try:
        parsed_port = int(port) if port is not None else None
        result = apply_proxy(
            enabled=enabled,
            port=parsed_port,
            apt_conf_path=cfg.apt_proxy_conf_path,
            profile_path=cfg.profile_proxy_path,
            dnf_conf_path=cfg.dnf_conf_path,
            gateway_ip=cfg.primary_gateway,
        )
    except (TypeError, ValueError) as exc:
        return web.json_response({"error": "bad_request", "message": str(exc)}, status=400)
    return web.json_response(result)


async def handle_files_list(request: web.Request) -> web.Response:
    cfg: RuntimeConfig = request.app[KEY_CFG]
    rel_path = request.query.get("path", "")
    try:
        listing = list_directory(cfg.home_root, rel_path, guest_username=cfg.guest_username)
    except PathTraversalError as exc:
        return web.json_response({"error": "forbidden", "message": str(exc)}, status=403)
    except FileNotFoundError as exc:
        return web.json_response({"error": "not_found", "message": str(exc)}, status=404)
    except NotADirectoryError as exc:
        return web.json_response({"error": "bad_request", "message": str(exc)}, status=400)
    return web.json_response(listing)


async def handle_files_upload(request: web.Request) -> web.Response:
    cfg: RuntimeConfig = request.app[KEY_CFG]
    rel_dir = request.query.get("path", "")

    content_type = request.headers.get("Content-Type", "")
    if content_type.startswith("multipart/"):
        reader = await request.multipart()
        uploaded_results: list[dict[str, Any]] = []
        target_dir = rel_dir
        async for part in reader:
            if part.name == "path":
                target_dir = (await part.text()).strip()
            elif part.name == "file":
                try:
                    filename = sanitize_upload_filename(part.filename or "upload.bin")
                    rel_file = f"{target_dir.rstrip('/')}/{filename}" if target_dir else filename
                    uploaded_results.append(
                        await stream_uploaded_part(
                            cfg.home_root, rel_file, part, guest_username=cfg.guest_username
                        )
                    )
                except PathTraversalError as exc:
                    return web.json_response({"error": "forbidden", "message": str(exc)}, status=403)
                except UploadTooLargeError as exc:
                    return web.json_response({"error": "payload_too_large", "message": str(exc)}, status=413)
                except (IsADirectoryError, ValueError) as exc:
                    return web.json_response({"error": "bad_request", "message": str(exc)}, status=400)
        if not uploaded_results:
            return web.json_response(
                {"error": "bad_request", "message": "No 'file' field in multipart upload"},
                status=400,
            )
        return web.json_response({"uploaded": uploaded_results})

    if not rel_dir:
        return web.json_response(
            {"error": "bad_request", "message": "Query param 'path' is required for raw upload"},
            status=400,
        )
    data = await request.read()
    try:
        result = write_uploaded_file(
            cfg.home_root, rel_dir, data, guest_username=cfg.guest_username
        )
    except PathTraversalError as exc:
        return web.json_response({"error": "forbidden", "message": str(exc)}, status=403)
    except (IsADirectoryError, ValueError) as exc:
        return web.json_response({"error": "bad_request", "message": str(exc)}, status=400)
    return web.json_response(result)


async def handle_files_download(request: web.Request) -> web.StreamResponse:
    cfg: RuntimeConfig = request.app[KEY_CFG]
    rel_path = request.query.get("path", "")
    if not rel_path:
        return web.json_response(
            {"error": "bad_request", "message": "Query param 'path' is required"},
            status=400,
        )
    try:
        target = resolve_safe_path(cfg.home_root, rel_path, guest_username=cfg.guest_username)
    except PathTraversalError as exc:
        return web.json_response({"error": "forbidden", "message": str(exc)}, status=403)

    if not target.is_file():
        return web.json_response(
            {"error": "not_found", "message": f"File not found: {rel_path}"},
            status=404,
        )
    safe_filename = re.sub(r'["\\\r\n]', "_", target.name)
    return web.FileResponse(
        path=target,
        headers={
            "Content-Disposition": f'attachment; filename="{safe_filename}"',
        },
    )


async def handle_capture_start(request: web.Request) -> web.Response:
    body = await _read_json_or_empty(request)
    capture: CaptureManager = request.app[KEY_CAPTURE]
    try:
        result = await capture.start(
            name=body.get("name"),
            interface=body.get("interface"),
            bpf_filter=body.get("bpf_filter"),
        )
    except ValueError as exc:
        return web.json_response({"error": "bad_request", "message": str(exc)}, status=400)
    except RuntimeError as exc:
        return web.json_response({"error": "conflict", "message": str(exc)}, status=409)
    return web.json_response(result)


async def handle_capture_stop(request: web.Request) -> web.Response:
    capture: CaptureManager = request.app[KEY_CAPTURE]
    result = await capture.stop()
    return web.json_response(result)


async def handle_packages_catalog(request: web.Request) -> web.Response:
    cfg: RuntimeConfig = request.app[KEY_CFG]
    result = await get_package_catalog(distro_id=cfg.distro or None)
    return web.json_response(result)


async def handle_packages_search(request: web.Request) -> web.Response:
    query = request.query.get("q", "").strip()
    if not query or len(query) > 64 or any(ord(ch) < 32 or ord(ch) == 127 for ch in query):
        return web.json_response(
            {"error": "bad_request", "message": "Query param 'q' must be 1..=64 printable characters"},
            status=400,
        )
    raw_limit = request.query.get("limit", "25")
    try:
        limit = int(raw_limit)
    except ValueError:
        return web.json_response(
            {"error": "bad_request", "message": "Query param 'limit' must be an integer"},
            status=400,
        )
    cfg: RuntimeConfig = request.app[KEY_CFG]
    try:
        result = await search_packages(
            query=query,
            limit=limit,
            distro_id=cfg.distro or None,
        )
    except ValueError as exc:
        return web.json_response({"error": "bad_request", "message": str(exc)}, status=400)
    return web.json_response(result)


async def handle_packages_install(request: web.Request) -> web.Response:
    body = await _read_json_or_empty(request)
    raw_toolkits = body.get("toolkits", [])
    raw_packages = body.get("packages", [])
    if raw_toolkits is None:
        raw_toolkits = []
    if raw_packages is None:
        raw_packages = []
    if not isinstance(raw_toolkits, list) or not isinstance(raw_packages, list):
        return web.json_response(
            {"error": "bad_request", "message": "'toolkits' and 'packages' must be lists"},
            status=400,
        )
    if not raw_toolkits and not raw_packages:
        return web.json_response(
            {
                "error": "bad_request",
                "message": "Provide at least one item in 'toolkits' or 'packages'",
            },
            status=400,
        )
    cfg: RuntimeConfig = request.app[KEY_CFG]
    try:
        result = await install_toolkits(
            toolkit_ids=[str(t) for t in raw_toolkits],
            packages=[str(p) for p in raw_packages],
            distro_id=cfg.distro or None,
            cfg=cfg,
        )
    except ValueError as exc:
        return web.json_response({"error": "bad_request", "message": str(exc)}, status=400)
    return web.json_response(result)


async def handle_set_root_password(request: web.Request) -> web.Response:
    body = await _read_json_or_empty(request)
    password = body.get("password")
    if (
        not isinstance(password, str)
        or not password
        or len(password) > 128
        or any(ch in password for ch in ("\0", "\r", "\n", "\u0085", "\u2028", "\u2029"))
    ):
        return web.json_response(
            {"error": "bad_request", "message": "Password must be 1..=128 chars with no newlines or nulls"},
            status=400,
        )
    if _is_posix():
        import shutil

        if not shutil.which("chpasswd"):
            return web.json_response(
                {"error": "unavailable", "message": "chpasswd binary not available"},
                status=503,
            )
        proc = await asyncio.create_subprocess_exec(
            "chpasswd",
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
        )
        _, stderr_b = await proc.communicate(f"root:{password}\n".encode("utf-8"))
        if proc.returncode != 0:
            err_msg = stderr_b.decode("utf-8", errors="replace").strip() or "chpasswd failed"
            return web.json_response({"error": "chpasswd_failed", "message": err_msg}, status=500)
    return web.json_response({"ok": True})


async def handle_setup_zsh(request: web.Request) -> web.Response:
    cfg: RuntimeConfig = request.app[KEY_CFG]
    lock: asyncio.Lock | None = request.app[KEY_SHELL_LOCK]
    if lock is None:
        lock = asyncio.Lock()
        request.app[KEY_SHELL_LOCK] = lock
    async with lock:
        result = await setup_zsh_shell(cfg)
    status = 200 if result.get("ok") else 500
    return web.json_response(result, status=status)
