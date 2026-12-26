"""Path-traversal-safe file operations scoped under /home/tinsley."""

from __future__ import annotations

import os
import stat as stat_mod
import uuid
from pathlib import Path
from typing import Any


class PathTraversalError(ValueError):
    """Raised when a requested path escapes the configured home root."""


class UploadTooLargeError(ValueError):
    """Raised when an uploaded file exceeds the configured maximum size."""


def sanitize_upload_filename(raw_name: str) -> str:
    """Validate and extract a strict single-segment upload filename."""
    if not raw_name or "\x00" in raw_name or any(ord(c) < 32 for c in raw_name):
        raise PathTraversalError("Upload filename contains invalid characters")
    if "/" in raw_name or "\\" in raw_name:
        raise PathTraversalError(f"Path separators are not permitted in upload filename: {raw_name!r}")
    name = raw_name.strip()
    if name in ("", ".", ".."):
        raise PathTraversalError(f"Invalid upload filename: {raw_name!r}")
    return name


def chown_guest(path: Path, username: str = "tinsley", recursive: bool = False) -> None:
    """Set ownership to `<username>:<username>` when running on POSIX."""
    if os.name != "posix":
        return
    try:
        import pwd

        pw = pwd.getpwnam(username)
    except (ImportError, KeyError):
        return

    try:
        if recursive and path.is_dir() and not path.is_symlink():
            for root, dirs, files in os.walk(path):
                os.chown(root, pw.pw_uid, pw.pw_gid)
                for name in dirs:
                    p = os.path.join(root, name)
                    if not os.path.islink(p):
                        os.chown(p, pw.pw_uid, pw.pw_gid)
                for name in files:
                    p = os.path.join(root, name)
                    if not os.path.islink(p):
                        os.chown(p, pw.pw_uid, pw.pw_gid)
        elif not path.is_symlink():
            os.chown(path, pw.pw_uid, pw.pw_gid)
    except PermissionError:
        # Non-root test or unprivileged environment
        pass


def chown_tinsley(path: Path, recursive: bool = False) -> None:
    """Backward-compatible wrapper setting ownership to `tinsley:tinsley`."""
    chown_guest(path, "tinsley", recursive=recursive)


def _strip_home_prefix(rel_path: str, guest_username: str = "tinsley") -> str:
    """Normalize incoming path, stripping optional `/home/<user>` or `/home/tinsley` prefix."""
    raw = rel_path.strip().replace("\\", "/")
    prefixes = [f"/home/{guest_username}"] if guest_username else []
    if "/home/tinsley" not in prefixes:
        prefixes.append("/home/tinsley")
    for prefix in prefixes:
        if raw == prefix or raw == f"{prefix}/":
            return ""
        if raw.startswith(f"{prefix}/"):
            raw = raw[len(prefix) + 1 :]
            break
    return raw.lstrip("/")


def resolve_safe_path(root: Path, rel_path: str, *, guest_username: str = "tinsley") -> Path:
    """Resolve rel_path strictly inside root, rejecting traversal and symlink escapes."""
    resolved_root = root.resolve()
    cleaned = _strip_home_prefix(rel_path, guest_username=guest_username)
    if not cleaned:
        return resolved_root

    cur = resolved_root
    for part in Path(cleaned).parts:
        if part in ("", "."):
            continue
        if part == "..":
            raise PathTraversalError(f"Parent traversal not permitted: {rel_path}")
        cur = cur / part
        if cur.is_symlink():
            resolved_link = cur.resolve()
            if not resolved_link.is_relative_to(resolved_root):
                raise PathTraversalError(f"Symlink escapes root directory: {rel_path}")

    candidate = (resolved_root / cleaned).resolve()
    if not candidate.is_relative_to(resolved_root):
        raise PathTraversalError(f"Path escapes root directory: {rel_path}")
    return candidate


def list_directory(root: Path, rel_path: str = "", *, guest_username: str = "tinsley") -> dict[str, Any]:
    """List files and subdirectories under a safe path without crashing on symlinks."""
    resolved_root = root.resolve()
    target = resolve_safe_path(resolved_root, rel_path, guest_username=guest_username)
    if not target.exists():
        raise FileNotFoundError(f"Path not found: {rel_path}")
    if not target.is_dir():
        raise NotADirectoryError(f"Not a directory: {rel_path}")

    entries: list[dict[str, Any]] = []
    for item in sorted(target.iterdir(), key=lambda p: p.name.lower()):
        try:
            st = item.lstat()
        except OSError:
            continue

        is_link = stat_mod.S_ISLNK(st.st_mode)
        is_dir = stat_mod.S_ISDIR(st.st_mode)

        if is_link:
            # Safely inspect symlink target; skip dangling or out-of-root symlinks
            try:
                resolved_item = item.resolve(strict=True)
            except OSError:
                continue
            if not resolved_item.is_relative_to(resolved_root):
                continue
            try:
                target_st = resolved_item.stat()
                is_dir = stat_mod.S_ISDIR(target_st.st_mode)
                size = target_st.st_size if not is_dir else 0
                mtime = int(target_st.st_mtime)
            except OSError:
                continue
        else:
            size = st.st_size if not is_dir else 0
            mtime = int(st.st_mtime)

        rel = (target / item.name).relative_to(resolved_root).as_posix()
        entries.append(
            {
                "name": item.name,
                "path": rel,
                "is_dir": is_dir,
                "size": size,
                "mtime": mtime,
            }
        )

    entries.sort(key=lambda e: (not e["is_dir"], str(e["name"]).lower()))
    current_rel = target.relative_to(resolved_root).as_posix()
    return {
        "path": "" if current_rel == "." else current_rel,
        "entries": entries,
    }


def write_uploaded_file(
    root: Path,
    rel_path: str,
    data: bytes,
    *,
    guest_username: str = "tinsley",
) -> dict[str, Any]:
    """Atomically write uploaded bytes to a safe path inside root, owned by guest user."""
    resolved_root = root.resolve()
    target = resolve_safe_path(resolved_root, rel_path, guest_username=guest_username)
    if target == resolved_root:
        raise ValueError("Target file path cannot be the root directory")
    if target.is_dir():
        raise IsADirectoryError(f"Target path is a directory: {rel_path}")

    # Track newly created parent directories so we can chown them to guest user
    missing_parents: list[Path] = []
    cur = target.parent
    while cur != resolved_root and not cur.exists():
        missing_parents.append(cur)
        cur = cur.parent

    target.parent.mkdir(parents=True, exist_ok=True)
    for parent in reversed(missing_parents):
        chown_guest(parent, guest_username)

    tmp = target.with_name(f".{target.name}.{uuid.uuid4().hex}.upload.tmp")
    try:
        tmp.write_bytes(data)
        chown_guest(tmp, guest_username)
        os.replace(tmp, target)
    except Exception:
        if tmp.exists():
            tmp.unlink(missing_ok=True)
        raise

    chown_guest(target, guest_username)
    return {
        "path": target.relative_to(resolved_root).as_posix(),
        "size": len(data),
    }


async def stream_uploaded_part(
    root: Path,
    rel_path: str,
    part: Any,
    max_bytes: int = 256 * 1024 * 1024,
    *,
    guest_username: str = "tinsley",
) -> dict[str, Any]:
    """Stream an aiohttp multipart body to disk in 64 KiB chunks with strict size bound."""
    resolved_root = root.resolve()
    target = resolve_safe_path(resolved_root, rel_path, guest_username=guest_username)
    if target == resolved_root:
        raise ValueError("Target file path cannot be the root directory")
    if target.is_dir():
        raise IsADirectoryError(f"Target path is a directory: {rel_path}")

    missing_parents: list[Path] = []
    cur = target.parent
    while cur != resolved_root and not cur.exists():
        missing_parents.append(cur)
        cur = cur.parent

    target.parent.mkdir(parents=True, exist_ok=True)
    for parent in reversed(missing_parents):
        chown_guest(parent, guest_username)

    tmp = target.with_name(f".{target.name}.{uuid.uuid4().hex}.upload.tmp")
    total = 0
    try:
        with tmp.open("wb") as fh:
            while True:
                chunk = await part.read_chunk(64 * 1024)
                if not chunk:
                    break
                total += len(chunk)
                if total > max_bytes:
                    raise UploadTooLargeError(f"Uploaded file exceeds {max_bytes} byte limit")
                fh.write(chunk)
        chown_guest(tmp, guest_username)
        os.replace(tmp, target)
    except Exception:
        if tmp.exists():
            tmp.unlink(missing_ok=True)
        raise

    chown_guest(target, guest_username)
    return {
        "path": target.relative_to(resolved_root).as_posix(),
        "size": total,
    }
