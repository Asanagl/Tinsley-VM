"""Authentication middleware for tinsley-agent."""

from __future__ import annotations

import hmac
from typing import Awaitable, Callable

from aiohttp import web

Handler = Callable[[web.Request], Awaitable[web.StreamResponse]]


def create_auth_middleware(expected_token: str) -> web.Middleware:
    """Create aiohttp middleware enforcing `Authorization: Bearer <token>`."""

    @web.middleware
    async def auth_middleware(request: web.Request, handler: Handler) -> web.StreamResponse:
        if not expected_token:
            return web.json_response(
                {"error": "agent_unconfigured", "message": "Agent token is not configured"},
                status=503,
            )

        auth_header = request.headers.get("Authorization", "")
        provided = ""
        if auth_header.startswith("Bearer "):
            provided = auth_header[len("Bearer ") :].strip()
        elif request.path == "/v1/pty":
            provided = request.query.get("token", "").strip()

        if not provided:
            return web.json_response(
                {"error": "unauthorized", "message": "Invalid or missing Bearer token"},
                status=401,
            )

        if not hmac.compare_digest(
            provided.encode("utf-8"), expected_token.encode("utf-8")
        ):
            return web.json_response(
                {"error": "unauthorized", "message": "Invalid or missing Bearer token"},
                status=401,
            )

        return await handler(request)

    return auth_middleware
