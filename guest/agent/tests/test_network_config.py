"""Tests for fw_cfg network parsing, gateway-aware proxy sync, and guest NIC configuration."""

from __future__ import annotations

import asyncio
from pathlib import Path

from tinsley_agent.bootstrap import configure_guest_network
from tinsley_agent.config import RuntimeConfig
from tinsley_agent.proxy import apply_proxy


def test_runtime_config_parses_network_payload_and_falls_back_safely() -> None:
    cfg = RuntimeConfig.from_dict(
        {
            "agent_token": "tok",
            "network": {
                "mode": "custom_lan",
                "primary_subnet_cidr": "192.168.50.0/24",
                "primary_ip": "192.168.50.20",
                "primary_gateway": "192.168.50.2",
                "primary_dns": "192.168.50.3",
                "primary_mac": "52:54:00:AA:BB:CC",
                "lan_subnet_cidr": "10.20.0.0/24",
                "lan_ip": "10.20.0.15",
                "lan_mac": "52:54:01:11:22:33",
            },
        }
    )
    assert cfg.network_mode == "custom_lan"
    assert cfg.primary_subnet_cidr == "192.168.50.0/24"
    assert cfg.primary_ip == "192.168.50.20"
    assert cfg.primary_gateway == "192.168.50.2"
    assert cfg.primary_dns == "192.168.50.3"
    assert cfg.primary_mac == "52:54:00:aa:bb:cc"
    assert cfg.lan_subnet_cidr == "10.20.0.0/24"
    assert cfg.lan_ip == "10.20.0.15"
    assert cfg.lan_mac == "52:54:01:11:22:33"

    bad = RuntimeConfig.from_dict(
        {
            "network": {
                "mode": "bogus",
                "primary_ip": "not-an-ip",
                "primary_mac": "bad-mac",
                "lan_ip": "also-bad",
            }
        }
    )
    assert bad.network_mode == "nat"
    assert bad.primary_ip == "10.0.2.15"
    assert bad.primary_mac == ""
    assert bad.lan_ip is None


def test_apply_proxy_uses_configured_gateway_ip(tmp_path: Path) -> None:
    apt_conf = tmp_path / "99tinsley-proxy"
    profile = tmp_path / "tinsley-proxy.sh"
    dnf_conf = tmp_path / "dnf.conf"
    dnf_conf.write_text("[main]\n", encoding="utf-8")

    res = apply_proxy(
        enabled=True,
        port=7890,
        apt_conf_path=apt_conf,
        profile_path=profile,
        dnf_conf_path=dnf_conf,
        gateway_ip="192.168.50.2",
    )
    assert res["proxy_url"] == "http://192.168.50.2:7890"
    assert "http://192.168.50.2:7890" in apt_conf.read_text(encoding="utf-8")
    profile_txt = profile.read_text(encoding="utf-8")
    assert 'no_proxy="localhost,127.0.0.1,192.168.50.2"' in profile_txt
    assert "proxy=http://192.168.50.2:7890" in dnf_conf.read_text(encoding="utf-8")

    # Disable cleans up cleanly
    apply_proxy(
        enabled=False,
        apt_conf_path=apt_conf,
        profile_path=profile,
        dnf_conf_path=dnf_conf,
    )
    assert not apt_conf.exists()
    assert not profile.exists()


def test_configure_guest_network_writes_systemd_units_and_cleans_lan_unit(tmp_path: Path) -> None:
    sys_net = tmp_path / "net"
    (sys_net / "eth0").mkdir(parents=True)
    (sys_net / "eth0" / "address").write_text("52:54:00:aa:bb:cc\n", encoding="utf-8")
    (sys_net / "eth1").mkdir(parents=True)
    (sys_net / "eth1" / "address").write_text("52:54:01:11:22:33\n", encoding="utf-8")
    netd_dir = tmp_path / "systemd-network"
    netd_dir.mkdir(parents=True)

    cmds: list[list[str]] = []

    async def fake_run(cmd: list[str]) -> tuple[int, str, str]:
        cmds.append(cmd)
        if cmd[:3] == ["ip", "-4", "-o"]:
            return (0, "2: eth0    inet 10.0.2.15/24 brd 10.0.2.255 scope global eth0", "")
        return (0, "", "")

    cfg = RuntimeConfig(
        network_mode="custom_lan",
        primary_subnet_cidr="192.168.50.0/24",
        primary_ip="192.168.50.20",
        primary_gateway="192.168.50.2",
        primary_dns="192.168.50.3",
        primary_mac="52:54:00:aa:bb:cc",
        lan_subnet_cidr="10.20.0.0/24",
        lan_ip="10.20.0.15",
        lan_mac="52:54:01:11:22:33",
        sys_net_root=sys_net,
        systemd_network_dir=netd_dir,
    )
    res = asyncio.run(configure_guest_network(cfg, run_cmd=fake_run))
    assert res["primary_iface"] == "eth0"
    assert res["lan_iface"] == "eth1"
    assert res["primary_changed"] is True

    primary_unit = (netd_dir / "05-tinsley.network").read_text(encoding="utf-8")
    assert "MACAddress=52:54:00:aa:bb:cc" in primary_unit
    assert "Address=192.168.50.20/24" in primary_unit
    assert "Gateway=192.168.50.2" in primary_unit
    assert "DNS=192.168.50.3" in primary_unit

    lan_unit = (netd_dir / "06-tinsley-lan.network").read_text(encoding="utf-8")
    assert "MACAddress=52:54:01:11:22:33" in lan_unit
    assert "Address=10.20.0.15/24" in lan_unit
    assert "Gateway=" not in lan_unit

    assert ["ip", "addr", "add", "192.168.50.20/24", "dev", "eth0"] in cmds
    assert ["ip", "route", "replace", "default", "via", "192.168.50.2", "dev", "eth0"] in cmds
    assert ["ip", "addr", "add", "10.20.0.15/24", "dev", "eth1"] in cmds

    # Switching back to NAT removes stale 06-tinsley-lan.network
    nat_cfg = RuntimeConfig(
        network_mode="nat",
        primary_subnet_cidr="10.0.2.0/24",
        primary_ip="10.0.2.15",
        primary_gateway="10.0.2.2",
        primary_dns="10.0.2.3",
        primary_mac="52:54:00:12:34:56",
        sys_net_root=sys_net,
        systemd_network_dir=netd_dir,
    )
    asyncio.run(configure_guest_network(nat_cfg, run_cmd=fake_run))
    assert not (netd_dir / "06-tinsley-lan.network").exists()
