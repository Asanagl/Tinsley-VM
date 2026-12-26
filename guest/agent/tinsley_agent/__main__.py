"""CLI entry point for running tinsley-agent."""

from __future__ import annotations

import logging

from aiohttp import web

from .app import create_app
from .config import load_fw_cfg


def main() -> None:
    logging.basicConfig(
        level=logging.INFO,
        format="%(asctime)s [%(levelname)s] %(name)s: %(message)s",
    )
    cfg = load_fw_cfg()
    app = create_app(cfg, run_bootstrap=True)
    web.run_app(app, host=cfg.listen_host, port=cfg.listen_port, access_log=None)


if __name__ == "__main__":
    main()
