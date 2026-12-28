"""Cross-distro package mirror latency probe and atomic repo config writer."""

from __future__ import annotations

import asyncio
import os
import re
import time
import uuid
from pathlib import Path
from typing import Any, Awaitable, Callable, Optional

import aiohttp

from .config import detect_os_release

DEBIAN_MIRRORS: dict[str, str] = {
    "ustc": "https://mirrors.ustc.edu.cn/debian",
    "tuna": "https://mirrors.tuna.tsinghua.edu.cn/debian",
    "aliyun": "https://mirrors.aliyun.com/debian",
    "official": "https://deb.debian.org/debian",
}

DISTRO_MIRRORS: dict[str, dict[str, str]] = {
    "debian13": DEBIAN_MIRRORS,
    "ubuntu2404": {
        "ustc": "https://mirrors.ustc.edu.cn/ubuntu",
        "tuna": "https://mirrors.tuna.tsinghua.edu.cn/ubuntu",
        "aliyun": "https://mirrors.aliyun.com/ubuntu",
        "official": "http://archive.ubuntu.com/ubuntu",
    },
    "kali": {
        "ustc": "https://mirrors.ustc.edu.cn/kali",
        "tuna": "https://mirrors.tuna.tsinghua.edu.cn/kali",
        "aliyun": "https://mirrors.aliyun.com/kali",
        "official": "https://http.kali.org/kali",
    },
    "centos_stream9": {
        "ustc": "https://mirrors.ustc.edu.cn/centos-stream",
        "tuna": "https://mirrors.tuna.tsinghua.edu.cn/centos-stream",
        "aliyun": "https://mirrors.aliyun.com/centos-stream",
        "official": "https://mirror.stream.centos.org",
    },
    "fedora42": {
        "ustc": "https://mirrors.ustc.edu.cn/fedora",
        "tuna": "https://mirrors.tuna.tsinghua.edu.cn/fedora",
        "aliyun": "https://mirrors.aliyun.com/fedora",
        "official": "https://dl.fedoraproject.org/pub/fedora/linux",
    },
}

DISTRO_PROBE_SUFFIX: dict[str, str] = {
    "debian13": "/dists/trixie/main/binary-amd64/Packages.xz",
    "ubuntu2404": "/dists/noble/main/binary-amd64/Packages.xz",
    "kali": "/dists/kali-rolling/main/binary-amd64/Packages.gz",
    "centos_stream9": "/9-stream/BaseOS/x86_64/os/images/pxeboot/vmlinuz",
    "fedora42": "/releases/42/Everything/x86_64/os/repodata/repomd.xml",
}

ProbeFn = Callable[[str, str], Awaitable[Optional[float]]]


async def _default_probe(
    name: str, base_url: str, probe_suffix: str = "/dists/trixie/main/binary-amd64/Packages.xz"
) -> float | None:
    """Measure effective ms-per-1MB throughput (lower is faster) via Range GET."""
    test_url = f"{base_url.rstrip('/')}{probe_suffix}"
    timeout = aiohttp.ClientTimeout(total=6.0, connect=3.0)
    headers = {"Range": "bytes=0-1048575"}
    start = time.monotonic()
    try:
        async with aiohttp.ClientSession(timeout=timeout, trust_env=True) as session:
            async with session.get(test_url, headers=headers, allow_redirects=True) as resp:
                if resp.status >= 400:
                    return None
                total_bytes = 0
                async for chunk in resp.content.iter_chunked(65536):
                    total_bytes += len(chunk)
                    if total_bytes >= 1_048_576:
                        break
                elapsed_ms = max((time.monotonic() - start) * 1000.0, 1.0)
                if total_bytes >= 65536:
                    # Normalize to effective ms per 1 MB so faster sustained throughput wins.
                    return round(elapsed_ms * (1_048_576.0 / total_bytes), 2)
                return round(elapsed_ms, 2)
    except Exception:
        return None


def render_debian_sources(base_url: str) -> str:
    """Render DEB822 /etc/apt/sources.list.d/debian.sources for Debian 13 trixie."""
    url = base_url.rstrip("/")
    security_url = (
        "https://deb.debian.org/debian-security"
        if "deb.debian.org" in url
        else f"{url}-security"
    )
    return (
        "Types: deb\n"
        f"URIs: {url}\n"
        "Suites: trixie trixie-updates\n"
        "Components: main contrib non-free non-free-firmware\n"
        "Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg\n\n"
        "Types: deb\n"
        f"URIs: {security_url}\n"
        "Suites: trixie-security\n"
        "Components: main contrib non-free non-free-firmware\n"
        "Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg\n"
    )


def render_ubuntu_sources(base_url: str) -> str:
    """Render DEB822 /etc/apt/sources.list.d/ubuntu.sources for Ubuntu 24.04 noble."""
    url = base_url.rstrip("/")
    security_url = (
        "http://security.ubuntu.com/ubuntu"
        if "archive.ubuntu.com" in url
        else url
    )
    return (
        "Types: deb\n"
        f"URIs: {url}\n"
        "Suites: noble noble-updates noble-backports\n"
        "Components: main restricted universe multiverse\n"
        "Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n\n"
        "Types: deb\n"
        f"URIs: {security_url}\n"
        "Suites: noble-security\n"
        "Components: main restricted universe multiverse\n"
        "Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n"
    )


def render_kali_sources(base_url: str) -> str:
    """Render /etc/apt/sources.list for Kali Linux rolling."""
    url = base_url.rstrip("/")
    return f"deb {url} kali-rolling main contrib non-free non-free-firmware\n"


def render_kali_deb822_sources(base_url: str) -> str:
    """Render DEB822 /etc/apt/sources.list.d/kali.sources for Kali Linux rolling."""
    url = base_url.rstrip("/")
    return (
        "Types: deb\n"
        f"URIs: {url}\n"
        "Suites: kali-rolling\n"
        "Components: main contrib non-free non-free-firmware\n"
        "Signed-By: /usr/share/keyrings/kali-archive-keyring.gpg\n"
    )


_CENTOS_SECTION_REPOS: dict[str, str] = {
    "baseos": "BaseOS",
    "baseos-debuginfo": "BaseOS",
    "baseos-source": "BaseOS",
    "appstream": "AppStream",
    "appstream-debuginfo": "AppStream",
    "appstream-source": "AppStream",
    "crb": "CRB",
    "crb-debuginfo": "CRB",
    "crb-source": "CRB",
    "highavailability": "HighAvailability",
    "nfv": "NFV",
    "rt": "RT",
    "resilientstorage": "ResilientStorage",
    "extras-common": "../SIGs/$stream/extras/$basearch/extras-common",
}


def _centos_baseurl(base_url: str, repo_rel: str) -> str:
    if repo_rel.startswith(".."):
        return f"{base_url}/{repo_rel}/"
    return f"{base_url}/$stream/{repo_rel}/$basearch/os/"


def _split_ini_sections(text: str) -> list[list[str]]:
    sections: list[list[str]] = []
    cur: list[str] = []
    for line in text.splitlines(keepends=True):
        if line.strip().startswith("[") and cur:
            sections.append(cur)
            cur = [line]
        else:
            cur.append(line)
    if cur:
        sections.append(cur)
    return sections


def _section_name(sec: list[str]) -> str | None:
    if not sec:
        return None
    head = sec[0].strip()
    if head.startswith("[") and head.endswith("]"):
        return head[1:-1].strip().lower()
    return None


def rewrite_dnf_repo_dir(repo_dir: Path, distro_id: str, base_url: str) -> Path:
    """Rewrite /etc/yum.repos.d repo files for CentOS Stream 9 or Fedora 42."""
    url = base_url.rstrip("/")
    updated_path = repo_dir
    if not repo_dir.is_dir():
        return updated_path

    is_official = "official" in url or "centos.org" in url or "fedoraproject.org" in url
    if distro_id == "centos_stream9":
        repo_files = sorted(repo_dir.glob("centos*.repo"))
    else:
        repo_files = [
            repo_dir / name
            for name in ("fedora.repo", "fedora-updates.repo")
            if (repo_dir / name).is_file()
        ]

    for repo_file in repo_files:
        text = repo_file.read_text(encoding="utf-8", errors="replace")
        sections = _split_ini_sections(text)
        out: list[str] = []

        for sec in sections:
            sec_id = _section_name(sec)
            if distro_id == "centos_stream9":
                repo_rel = _CENTOS_SECTION_REPOS.get(sec_id or "")
                if repo_rel is None:
                    out.extend(sec)
                    continue
                if is_official:
                    for ln in sec:
                        if re.match(r"^\s*#\s*metalink\s*=", ln):
                            out.append(re.sub(r"^(\s*)#\s*(metalink\s*=)", r"\1\2", ln))
                        elif re.match(r"^\s*baseurl\s*=", ln):
                            out.append("#" + ln)
                        else:
                            out.append(ln)
                else:
                    target_baseurl = _centos_baseurl(url, repo_rel)
                    saw_baseurl = False
                    for ln in sec:
                        if re.match(r"^\s*metalink\s*=", ln):
                            out.append("#" + ln)
                        elif re.match(r"^\s*#?\s*baseurl\s*=", ln):
                            out.append(f"baseurl={target_baseurl}\n")
                            saw_baseurl = True
                        else:
                            out.append(ln)
                    if not saw_baseurl:
                        if out and not out[-1].endswith("\n"):
                            out[-1] = out[-1] + "\n"
                        out.append(f"baseurl={target_baseurl}\n")
            else:
                # Fedora 42: only modify sections in fedora.repo / fedora-updates.repo whose baseurl is a Fedora repo URL
                has_fedora_url = any(
                    "download.example/pub/fedora/linux" in ln
                    or re.search(r"^\s*#?\s*baseurl\s*=\s*https?://[^/]+/fedora", ln)
                    for ln in sec
                )
                if not has_fedora_url:
                    out.extend(sec)
                    continue
                if is_official:
                    for ln in sec:
                        if re.match(r"^\s*#\s*metalink\s*=", ln):
                            out.append(re.sub(r"^(\s*)#\s*(metalink\s*=)", r"\1\2", ln))
                        elif re.match(r"^\s*baseurl\s*=", ln):
                            out.append("#" + ln)
                        else:
                            out.append(ln)
                else:
                    for ln in sec:
                        if re.match(r"^\s*metalink\s*=", ln):
                            out.append("#" + ln)
                        elif "download.example/pub/fedora/linux" in ln:
                            out.append(
                                re.sub(
                                    r"^\s*#?\s*baseurl\s*=\s*https?://download\.example/pub/fedora/linux",
                                    f"baseurl={url}",
                                    ln,
                                )
                            )
                        elif re.match(r"^\s*#?\s*baseurl\s*=\s*https?://[^/]+/fedora", ln):
                            out.append(
                                re.sub(
                                    r"^\s*#?\s*baseurl\s*=\s*https?://[^/]+/fedora",
                                    f"baseurl={url}",
                                    ln,
                                )
                            )
                        else:
                            out.append(ln)

        atomic_write_text(repo_file, "".join(out))
        updated_path = repo_file
    return updated_path


def atomic_write_text(target: Path, content: str) -> None:
    """Atomically write text content to target via unique temp file + os.replace."""
    target.parent.mkdir(parents=True, exist_ok=True)
    tmp = target.with_name(f".{target.name}.{uuid.uuid4().hex}.tmp")
    try:
        tmp.write_text(content, encoding="utf-8")
        os.replace(tmp, target)
    except Exception:
        tmp.unlink(missing_ok=True)
        raise


def default_sources_path_for_distro(distro_id: str) -> Path:
    if distro_id == "ubuntu2404":
        return Path("/etc/apt/sources.list.d/ubuntu.sources")
    if distro_id == "kali":
        return Path("/etc/apt/sources.list.d/kali.sources")
    if distro_id in ("centos_stream9", "fedora42"):
        return Path("/etc/yum.repos.d")
    return Path("/etc/apt/sources.list.d/debian.sources")


async def select_fastest_mirror(
    mirror: str = "auto",
    sources_path: Path | None = None,
    probe_fn: ProbeFn | None = None,
    distro_id: str | None = None,
) -> dict[str, Any]:
    """Probe mirrors concurrently for the current distro and atomically write repo configs."""
    resolved_distro = distro_id or detect_os_release()["distro_id"]
    mirrors_map = DISTRO_MIRRORS.get(resolved_distro, DEBIAN_MIRRORS)
    suffix = DISTRO_PROBE_SUFFIX.get(resolved_distro, "/dists/trixie/Release")
    target_path = sources_path or default_sources_path_for_distro(resolved_distro)

    requested = mirror.strip().lower()
    if requested != "auto":
        if requested not in mirrors_map:
            raise ValueError(f"Unknown mirror: {mirror}")
        selected_name = requested
        selected_url = mirrors_map[requested]
        latencies: dict[str, float | None] = {}
    else:
        names = list(mirrors_map.keys())
        if probe_fn is not None:
            tasks = [probe_fn(name, mirrors_map[name]) for name in names]
        else:
            tasks = [_default_probe(name, mirrors_map[name], suffix) for name in names]
        results = await asyncio.gather(*tasks, return_exceptions=True)
        latencies = {}
        for name, res in zip(names, results):
            latencies[name] = res if isinstance(res, (int, float)) else None

        reachable = [(name, ms) for name, ms in latencies.items() if ms is not None]
        if reachable:
            selected_name, _ = min(reachable, key=lambda item: item[1])
        else:
            selected_name = "official"
        selected_url = mirrors_map[selected_name]

    if resolved_distro in ("centos_stream9", "fedora42"):
        written = rewrite_dnf_repo_dir(target_path, resolved_distro, selected_url)
        final_path_str = str(written)
    else:
        if resolved_distro == "ubuntu2404":
            content = render_ubuntu_sources(selected_url)
        elif resolved_distro == "kali":
            content = (
                render_kali_deb822_sources(selected_url)
                if target_path.name.endswith(".sources")
                else render_kali_sources(selected_url)
            )
        else:
            content = render_debian_sources(selected_url)
        atomic_write_text(target_path, content)
        if sources_path is None:
            legacy_list = Path("/etc/apt/sources.list")
            if legacy_list.exists() and target_path != legacy_list:
                legacy_list.unlink(missing_ok=True)
        final_path_str = str(target_path)

    return {
        "selected": selected_name,
        "url": selected_url,
        "distro": resolved_distro,
        "sources_path": final_path_str,
        "latencies_ms": latencies,
    }
