# NtscVM-Cage

面向 Windows 用户的**本地多发行版 Linux 计算机网络实验虚拟机**（基于 **Tauri v2 + Rust + QEMU/WHPX + SLIRP**）。支持 **Debian 13、Ubuntu 24.04 LTS、CentOS Stream 9、Fedora Cloud 42、Kali Linux** 五大预设发行版自动装机与多实例隔离管理。

> **Overview**: **NtscVM-Cage** is a self-contained Windows desktop lab environment (Tauri v2, Rust, QEMU/WHPX with `libslirp`) for computer networking and security experiments. It automates NoCloud provisioning across 5 Linux distributions (`Debian 13`, `Ubuntu 24.04 LTS`, `CentOS Stream 9`, `Fedora Cloud 42`, `Kali Linux`), manages isolated per-instance virtual disks (`system.qcow2` + `home.qcow2`), provides dynamic QMP SLIRP port forwarding with listening-port auto-discovery, embeds multi-tab `xterm.js` and `noVNC` desktops alongside native Windows Terminal SSH and `mstsc.exe` RDP launchers, and auto-imports host SSH public keys.

---

## 界面预览

| 环境概览（浅色模式） | 部署向导（暗色模式 · 多发行版与镜像测速） |
| :---: | :---: |
| ![环境概览（浅色模式）](docs/screenshots/overview-light.png) | ![部署向导（暗色模式）](docs/screenshots/wizard-dark.png) |

---

## 核心特性（v0.2.0）

- **实时装机日志、结构化排障与一键修复（v0.2.0）**：部署向导与设置页内嵌实时 `Host / Guest / Serial` 装机与串口日志面板（自动剥离 ANSI 控制符并脱敏敏感凭据），失败时自动留存 `last-provision-failure.log` 并通过诊断卡片识别 6 类常见故障（WHPX 未开启、磁盘空间不足、QEMU 被 SAC/安全软件拦截、装机超时、镜像源超时等），支持管理员一键开启 WHPX、自动探测宿主机代理、安全清理下载临时缓存（保留已校验镜像与虚拟机磁盘）与一键导出脱敏诊断包。
- **官方自动更新与端到端 CI / 代码签名流水线（v0.2.0）**：集成 `tauri-plugin-updater` 官方更新通道（支持 GitHub Releases 签名 `latest.json` 检查与静默安装），新增 Linux KVM 五发行版自动装机与 Windows TCG 冒烟工作流（`.github/workflows/e2e-provision.yml`），发布流水线支持 Azure Trusted Signing / SignPath / PFX 代码签名与更新包签名（详见 [docs/CODE_SIGNING.md](docs/CODE_SIGNING.md)）。

- **全栈性能优化与 GPU 合成微动效（v0.1.3）**：前端采用 `React.lazy` 按需拆分 `xterm.js`、`noVNC` 与 7 个子页（首屏 JS 体积从 `717,406 B` 降至 `366,894 B`，降幅 **48.86%**）并保留已访问面板实例状态；引入页面可见性与操作态自适应轮询（`1500/2000/5000/8000 ms`）及侧栏遥测零重绘隔离；全界面改用 GPU `scaleX` 进度条与 120–160ms 合成动效并完整支持 `prefers-reduced-motion`；Rust/Tauri 层引入配置指纹缓存、HTTP 连接池复用与并行健康采样，Guest Agent `/proc` 扫描启用 inode 集合缓存，降低后台轮询延迟与 CPU 占用。
- **五大发行版自动装机与多实例管理**：支持 `Debian 13`、`Ubuntu 24.04 LTS`、`CentOS Stream 9`、`Fedora Cloud 42` 与 `Kali Linux`，基于官方校验文件（SHA-256 / SHA-512）校验拉取或离线导入 `.qcow2` / `.tar.xz`，通过本地 NoCloud HTTP 种子服务自动注入 Guest Agent 与工具包；每实例独立 `vm/<id>/system.qcow2` 与 `home.qcow2` 磁盘，支持侧栏下拉一键切换与删除，同时向下兼容 `v0.1.0`/`v0.1.1` 旧版单实例目录布局。
- **跨发行版模块化工具包与国内镜像测速**：内置 `net_core`、`packet_sec`、`web_lab`、`dev_build`、`desktop` 五组跨 `apt`/`dnf` 工具包，既可在向导装机时勾选，也可在运行中通过「工具包」页或 `ntscvm pkg install` 按需补充；支持 **USTC / TUNA / Aliyun** 国内软件源测速切换与宿主机代理同步（`http://10.0.2.2:<port>`）。
- **QEMU 原生 QMP 动态端口转发与自动发现**：免重启通过 QMP `hostfwd_add` / `hostfwd_remove` 热增删与启停 TCP/UDP 转发规则；自动扫描虚拟机 `/proc/net` 新监听端口并提示一键映射；绑定 `0.0.0.0` 对局域网暴露时强制二次确认。
- **宿主机 SSH 公钥自动导入与凭据隔离**：自动扫描 `%USERPROFILE%\.ssh\id_{ed25519,rsa,ecdsa}.pub` 并合并自定义公钥注入虚拟机 `~/.ssh/authorized_keys`（含 SELinux `restorecon` 处理）；持久化随机生成 Agent Token、VNC 与 RDP 密码并经 `fw_cfg` 注入，私密文件启用 Windows `icacls` NTFS ACL 隔离。
- **宿主机对比遥测与一键边界抓包**：通过 Win32 API 实时采集宿主机与 QEMU 进程 CPU / 内存占用对照；拓扑页实时展示 `宿主机 ↔ QEMU SLIRP (10.0.2.0/24) ↔ eth0` 收发吞吐并支持 `tcpdump` 一键抓取 `.pcapng` 文件导出至宿主机。
- **终端、图形桌面与文件共享**：内嵌多标签 `xterm.js` 终端（含 CTF 常用网络命令速查抽屉）与一键唤起 Windows Terminal 原生 SSH；内嵌 `noVNC` XFCE4 桌面并支持一键启动 Windows 原生 `mstsc.exe` RDP；支持 `/home/ntsc` 目录浏览器与安全上传下载（拦截路径穿越与 Windows 保留名）。
- **安装盘符检测与安全存储迁移**：`doctor` 与界面自动检测程序运行目录与存储目录盘符；若运行于非 C 盘，主动提示潜在权限/路径风险并支持在「设置」页安全迁移大容量虚拟磁盘目录。

---

## 支持发行版与工具包矩阵

| 发行版 ID | 名称 | 包管理器 | 装机方式 | 镜像来源 |
| :--- | :--- | :--- | :--- | :--- |
| `debian13` | Debian 13 (Trixie) | `apt` | 预构建 Base/Desktop 或 GenericCloud | Release / USTC / 官方 |
| `ubuntu2404` | Ubuntu 24.04 LTS (Noble) | `apt` | Cloud Image + NoCloud 自动装机 | TUNA / USTC / 官方 |
| `centos_stream9` | CentOS Stream 9 | `dnf` | GenericCloud + CRB/EPEL + NoCloud | CentOS 官方 |
| `fedora42` | Fedora Cloud 42 | `dnf` | Cloud Base + Btrfs 自动扩容 + NoCloud | TUNA / USTC / 官方 |
| `kali` | Kali Linux (Rolling) | `apt` | 官方 Cloud `.tar.xz` 校验转 `qcow2` | Kali 官方 |

- **`net_core`**：`iproute2`, `netcat`, `socat`, `dnsutils` / `bind-utils`, `iperf3`, `nftables`, `curl`
- **`packet_sec`**：`tcpdump`, `tshark`, `nmap`, `hping3`, `scapy`
- **`web_lab`**：`nginx`, `dnsmasq`, `lftp`, `jq`, `python3-pip`
- **`dev_build`**：`git`, `vim`, `tmux`, `build-essential` / `gcc`, `python3-venv`
- **`desktop`**：XFCE4, TigerVNC (`Xvnc`), `noVNC`, `xrdp`, Wireshark（免 root 抓包组）, `firefox-esr` / `firefox`

---

## 安装方式（v0.2.0）

> **安装位置建议（推荐 C 盘）**
> 建议将程序本体安装在 **C 盘（系统盘）默认用户目录**，以保证 Windows 用户配置 NTFS ACL 权限边界清晰、避免外接或非固定盘符断开导致路径失效，同时降低 WHPX/Hyper-V 路径解析与安全策略冲突。若系统盘空间紧张，可在程序安装于 C 盘后，于「设置 → 存储位置与盘符」中仅将大体积 `.qcow2` 磁盘迁移至 D/E 盘。

请前往 [GitHub Releases](https://github.com/Asanagl/NtscVM-Cage/releases) 下载对应安装包，并配合同页发布的 `SHA256SUMS.txt` 校验文件完整性：

| 分发形态 | 文件名 | 适用场景与数据目录 |
| :--- | :--- | :--- |
| **NSIS 安装包（推荐）** | `NtscVM-Cage_0.2.0_x64-setup.exe` | 按当前用户安装，无需管理员权限；数据存储于 `%USERPROFILE%\.ntscvm-cage\` |
| **Portable 便携版** | `NtscVM-Cage_v0.2.0_x64-portable.zip` | 解压即用；默认使用 `%USERPROFILE%\.ntscvm-cage\`，运行 `Launch-Portable-LocalData.cmd` 可隔离至同目录 `data\` |
| **MSIX 应用包** | `NtscVM-Cage_0.2.0_x64.msix` | Windows 10/11 包分发测试（附带应用执行别名 `ntscvm.exe`；自签名安装说明见 [packaging/msix/README-MSIX-PUBLISH.md](packaging/msix/README-MSIX-PUBLISH.md)） |

---

## CLI 常用命令（`ntscvm.exe`）

```powershell
# 环境体检（OS、磁盘空间、安装盘符、WebView2、WHPX、QEMU 完整性）
ntscvm doctor --json

# 实例生命周期管理（支持 debian13 / ubuntu2404 / centos_stream9 / fedora42 / kali）
ntscvm instance ls
ntscvm instance create --distro ubuntu2404 --name ubuntu-lab --toolkits net_core,packet_sec,web_lab
ntscvm instance use ubuntu-lab

# 启停、状态与重置
ntscvm vm start
ntscvm vm status --json
ntscvm vm reset --mode system     # system | factory | upgrade-desktop
ntscvm vm stop

# 模块化工具包管理
ntscvm pkg ls
ntscvm pkg install dev_build desktop

# QMP 动态端口转发与导出诊断包
ntscvm port add --protocol tcp --bind 127.0.0.1 --host 8080 --guest 80 --name http
ntscvm port toggle <id> --enabled false
ntscvm port ls
ntscvm ssh
ntscvm diagnose --json
ntscvm logs --lines 120
ntscvm cache clean
ntscvm proxy detect
ntscvm diag -o ntscvm-diag.zip
```

---

## 开发者构建、测试与打包

前置要求：Windows 10 22H2+ / Windows 11 (x64)、Rust `stable-x86_64-pc-windows-msvc`、MSVC Build Tools 2022 + Windows SDK `10.0.26100.0`、Node.js 24 + `pnpm` 11、Python 3.11+。

```powershell
# 1. 拉取或本地导入并校验 QEMU 11.1.0 运行时到 runtime/qemu/
cargo xtask fetch-runtime
# 或本地导入：cargo xtask fetch-runtime --from-local <path-to-qemu-dir>

# 2. 格式、Clippy 与工作区单元测试
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets

# 3. Guest Agent 单测（Windows / Linux）
python -m pip install -e "./guest/agent[dev]"
pytest -v guest/agent/tests

# 4. 前端类型检查、Vitest 单测与构建
pnpm --dir app/ui install --frozen-lockfile
pnpm --dir app/ui test
pnpm --dir app/ui build

# 5. 构建 Release CLI + Tauri NSIS 安装包 + Portable / MSIX 产物
cargo build --release -p ntscvm-cli
node app/ui/node_modules/@tauri-apps/cli/tauri.js build --bundles nsis
cargo xtask package-portable --version 0.2.0
cargo xtask package-msix --version 0.2.0.0 --self-sign-dev
cargo xtask package-qemu-runtime
```

仓库已配置自动化 GitHub Actions 工作流：
- [.github/workflows/ci.yml](.github/workflows/ci.yml)：在 `main` 分支 `push` / `pull_request` 时自动执行 Rust 格式化与 Clippy、Tauri 检查、前端 Vitest/Vite 构建以及 Windows & Ubuntu 双平台 Guest Agent `pytest`。
- [.github/workflows/release.yml](.github/workflows/release.yml)：在推送 `v*` 标签或手动触发时，自动在 `windows-latest` 上打包 NSIS、Portable ZIP、MSIX 与 QEMU 运行时并发布到 GitHub Releases。

---

## 文档与参与贡献

- 系统架构总览：[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- 跨层契约与接口规范：[docs/architecture-contracts.md](docs/architecture-contracts.md)
- 代码审查规范：[docs/CODE_REVIEW_GUIDELINES.md](docs/CODE_REVIEW_GUIDELINES.md)
- `v0.1.0` 安全与代码审计归档：[docs/audits/CODE_REVIEW_v0.1.0.md](docs/audits/CODE_REVIEW_v0.1.0.md)
- 代码签名与自动更新配置指南：[docs/CODE_SIGNING.md](docs/CODE_SIGNING.md)
- MSIX 签名与商店发布指南：[packaging/msix/README-MSIX-PUBLISH.md](packaging/msix/README-MSIX-PUBLISH.md)
- 贡献指南：[CONTRIBUTING.md](CONTRIBUTING.md)
- 安全漏洞上报政策：[SECURITY.md](SECURITY.md)
- 版本更新日志：[CHANGELOG.md](CHANGELOG.md)

---

## 许可证

本项目源代码采用 [MIT License](LICENSE)；随安装包分发的 QEMU 运行时遵循 `GPL-2.0-or-later`，各 Linux 发行版云镜像遵循各自上游开源许可协议。
