"""Shared pytest fixtures for Linux/Windows CI compatibility."""

from __future__ import annotations

import os
from pathlib import Path

import pytest

import tinsley_agent.app as app_mod
import tinsley_agent.desktop as desktop_mod
import tinsley_agent.pty_shim as pty_mod

_REAL_GET_GUEST_IDENTITY = pty_mod.get_guest_identity


@pytest.fixture(autouse=True)
def _posix_fallback_tinsley_identity(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    """Provide current-user identity on POSIX CI runners where guest users do not exist."""
    if os.name == "posix":

        def _fallback_identity(username: str = "tinsley") -> tuple[int, int, list[int], str, str]:
            real = _REAL_GET_GUEST_IDENTITY(username)
            if real is not None:
                return real
            return (os.getuid(), os.getgid(), [os.getgid()], str(tmp_path), "/bin/sh")

        monkeypatch.setattr(app_mod, "get_guest_identity", _fallback_identity)
        monkeypatch.setattr(pty_mod, "get_guest_identity", _fallback_identity)
        monkeypatch.setattr(desktop_mod, "get_guest_identity", _fallback_identity)
        monkeypatch.setattr(pty_mod, "get_tinsley_identity", lambda: _fallback_identity("tinsley"))
