#!/usr/bin/env bash
# Tinsley-VM golden image finalization script
# Disables cloud-init for fast runtime boots (fw_cfg replaces cidata.iso)
# and minimizes image size before zstd qcow2 compression.
set -euo pipefail

echo "[finalize] Configuring cloud-init ConditionPathExists drop-ins for fast runtime boots..."
rm -f /etc/cloud/cloud-init.disabled
for unit in cloud-init-local cloud-init cloud-config cloud-final; do
  mkdir -p "/etc/systemd/system/${unit}.service.d"
  cat <<'EOF' > "/etc/systemd/system/${unit}.service.d/tinsley.conf"
[Unit]
ConditionPathExists=!/sys/firmware/qemu_fw_cfg/by_name/opt/tinsley/runtime/raw
EOF
done
systemctl daemon-reload 2>/dev/null || true
cloud-init clean --logs 2>/dev/null || true

echo "[finalize] Cleaning APT caches and temporary files..."
export DEBIAN_FRONTEND=noninteractive
apt-get autoremove -y --purge || true
apt-get clean
rm -rf /var/lib/apt/lists/* /tmp/* /var/tmp/*

echo "[finalize] Resetting machine-id and logs..."
truncate -s 0 /etc/machine-id
rm -f /var/lib/dbus/machine-id
find /var/log -type f -exec truncate -s 0 {} + 2>/dev/null || true
journalctl --rotate 2>/dev/null || true
journalctl --vacuum-time=1s 2>/dev/null || true

echo "[finalize] Zeroing free space for better zstd compression..."
sync
