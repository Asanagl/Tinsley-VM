#cloud-config
# Tinsley-VM NoCloud cloud-init template for offline golden image build
# Aligned with plan.md Section 6.1 - 6.4

hostname: tinsley-vm
manage_etc_hosts: true

users:
  - name: tinsley
    gecos: Tinsley-VM Lab User
    shell: /bin/bash
    groups: [sudo, wireshark]
    sudo: ALL=(ALL) NOPASSWD:ALL
    lock_passwd: false
    plain_text_passwd: tinsley

ssh_pwauth: false

write_files:
  - path: /etc/skel/Desktop/wireshark.desktop
    permissions: '0755'
    content: |
      [Desktop Entry]
      Version=1.0
      Type=Application
      Name=Wireshark
      Comment=Network Protocol Analyzer
      Exec=wireshark
      Icon=wireshark
      Terminal=false
      Categories=Network;System;

  - path: /etc/skel/Desktop/firefox-esr.desktop
    permissions: '0755'
    content: |
      [Desktop Entry]
      Version=1.0
      Type=Application
      Name=Firefox ESR
      Comment=Web Browser
      Exec=firefox-esr
      Icon=firefox-esr
      Terminal=false
      Categories=Network;WebBrowser;

  - path: /etc/skel/Desktop/xfce4-terminal.desktop
    permissions: '0755'
    content: |
      [Desktop Entry]
      Version=1.0
      Type=Application
      Name=Terminal
      Comment=XFCE Terminal
      Exec=xfce4-terminal
      Icon=utilities-terminal
      Terminal=false
      Categories=System;TerminalEmulator;

  - path: /etc/skel/.vnc/xstartup
    permissions: '0755'
    content: |
      #!/bin/sh
      unset SESSION_MANAGER
      unset DBUS_SESSION_BUS_ADDRESS
      exec startxfce4

  - path: /etc/skel/.xsession
    permissions: '0755'
    content: |
      #!/bin/sh
      unset SESSION_MANAGER
      unset DBUS_SESSION_BUS_ADDRESS
      exec startxfce4

  - path: /etc/sysctl.d/99-tinsley-net.conf
    permissions: '0644'
    content: |
      # Enable IPv4 forwarding for netns / virtual router labs
      net.ipv4.ip_forward = 1

runcmd:
  # Preseed non-root dumpcap capability for wireshark-common
  - echo "wireshark-common wireshark-common/install-setuid boolean true" | debconf-set-selections
  - export DEBIAN_FRONTEND=noninteractive
  # Fast 3-second curl mirror probe before apt-get update
  - |
    BEST_MIRROR="https://deb.debian.org/debian"
    BEST_TIME="999"
    for M in \
      "https://mirrors.ustc.edu.cn/debian" \
      "https://mirrors.tuna.tsinghua.edu.cn/debian" \
      "https://mirrors.aliyun.com/debian" \
      "https://deb.debian.org/debian"; do
      T=$(curl -fsS -o /dev/null -w '%{time_total}' --max-time 3 "${M}/dists/trixie/Release" 2>/dev/null || true)
      if [ -n "$T" ]; then
        IS_BETTER=$(awk -v t="$T" -v b="$BEST_TIME" 'BEGIN { print (t < b) ? 1 : 0 }')
        if [ "$IS_BETTER" = "1" ]; then
          BEST_TIME="$T"
          BEST_MIRROR="$M"
        fi
      fi
    done
    if echo "$BEST_MIRROR" | grep -q "deb.debian.org"; then
      SEC_MIRROR="https://deb.debian.org/debian-security"
    else
      SEC_MIRROR="${BEST_MIRROR}-security"
    fi
    cat <<EOF > /etc/apt/sources.list.d/debian.sources
    Types: deb
    URIs: ${BEST_MIRROR}
    Suites: trixie trixie-updates
    Components: main contrib non-free non-free-firmware
    Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg

    Types: deb
    URIs: ${SEC_MIRROR}
    Suites: trixie-security
    Components: main contrib non-free non-free-firmware
    Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg
    EOF
    rm -f /etc/apt/sources.list
  - apt-get update
  - |
    if [ -n "{{PACKAGES_FILE_URL}}" ]; then
      curl -fsSL "{{PACKAGES_FILE_URL}}" -o /tmp/packages.txt
      grep -vE '^\s*(#|$)' /tmp/packages.txt | xargs apt-get install -y --no-install-recommends -o Dpkg::Options::="--force-confdef" -o Dpkg::Options::="--force-confold"
      rm -f /tmp/packages.txt
    fi
  # Ensure wireshark group and non-root dumpcap capabilities (plan.md Section 6.1)
  - groupadd -f wireshark
  - usermod -aG wireshark tinsley
  - |
    if [ -x /usr/bin/dumpcap ]; then
      chgrp wireshark /usr/bin/dumpcap
      chmod 750 /usr/bin/dumpcap
      setcap cap_net_raw,cap_net_admin=eip /usr/bin/dumpcap
    fi
  # Copy desktop shortcuts to /home/tinsley/Desktop if directory exists
  - mkdir -p /home/tinsley/Desktop /home/tinsley/captures
  - cp -n /etc/skel/Desktop/*.desktop /home/tinsley/Desktop/ || true
  - chown -R tinsley:tinsley /home/tinsley
  # Disable xrdp auto-start at boot so tinsley-agent manages desktop sessions exclusively
  - systemctl disable xrdp || true
  - systemctl disable xrdp-sesman || true
  # Deploy tinsley-agent if staged by build-guest HTTP server
  - |
    if [ -n "{{AGENT_TARBALL_URL}}" ]; then
      mkdir -p /opt/tinsley-agent
      curl -fsSL "{{AGENT_TARBALL_URL}}" | tar -xz -C /opt/tinsley-agent
      cp /opt/tinsley-agent/systemd/tinsley-agent.service /etc/systemd/system/tinsley-agent.service
      systemctl daemon-reload
      systemctl enable tinsley-agent.service
    fi
  # Run finalize script if provided, otherwise run inline cleanup
  - |
    if [ -n "{{FINALIZE_URL}}" ]; then
      curl -fsSL "{{FINALIZE_URL}}" | bash
    fi

power_state:
  mode: poweroff
  message: "Tinsley-VM golden image build complete"
  timeout: 30
  condition: true
