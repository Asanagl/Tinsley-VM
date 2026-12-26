# Tinsley-VM 技术架构与实施方案

> [!IMPORTANT]
> 本文档为 **Tinsley-VM** 的技术架构与系统设计说明，借鉴了开源沙盒项目 `claude-cage` 的工程化封装理念，并结合 Windows 本地虚拟化与计算机网络教学场景做了全面优化。

---

## 1. 项目定位与核心设计目标（Tinsley-VM）

**Tinsley-VM** 是一款面向 Windows 用户的**即装即用、开箱即学的本地 Linux 计算机网络实验虚拟机**，旨在让计算机初学者与进阶学习者摆脱繁琐的虚拟机配置，拥有一台随时可启、网络链路清晰透明、弄坏可秒级重置的完整 Linux 实验环境。

- **去课程化、重自由探索与直观可观测**：不设死板的闯关课程大纲或强制答题限制，而是把底层网络链路（宿主机、虚拟路由器 NAT、端口转发、虚拟机监听端口、真实报文）以透明可视的方式呈现出来，让用户自由敲命令、搭服务、抓真包。
- **三种灵活交互模式**：
  - **仅终端模式**：极速轻量启动，内嵌多标签终端 + 一键唤起 Windows Terminal 原生 SSH。
  - **图形桌面模式**：可选轻量 XFCE 桌面，提供**内嵌 Web 桌面（noVNC）**与 **Windows 原生高清远程桌面（RDP）**双引擎。
  - **动态端口映射模式**：无需重启虚拟机即可热增删 TCP/UDP 映射规则，并自动探测虚拟机内新增监听端口、一键暴露到宿主机。
- **计网工具开箱齐备 + 自由扩展**：预装 `nc`、`tcpdump`、`tshark`、`nmap`、`curl`、`dig`、`iproute2`、`scapy`、`nftables` 等全套 CLI 工具；桌面版额外预装 **Wireshark**（已配好免 root 抓包权限）与 **Firefox ESR**；同时完整保留 `apt` 包管理器与免密 `sudo`，支持用户自由安装任意工具或自建复杂多节点网络拓扑。
- **零门槛安装与低侵入运行**：单用户安装包（约 50MB，无需用户预装 Rust/Go/Node/Python/QEMU/SSH），首次启动自动执行环境体检、多镜像源并发测速下载与 SHA-256 哈希校验。

---

## 2. 核心架构演进：为什么放弃宿主 `frp` 改为“最优且经典”的本地虚拟化方案

此前讨论中曾评估过在宿主机与虚拟机之间通过 `frps.exe + frpc` 建立转发隧道的方案。经工程可靠性与教学直观性评估，本方案正式**放弃宿主内置 `frp`**，改用业界最经典、稳定且与计算机网络原理完全一致的本地虚拟化通信栈：

| 对比维度 | 原方案（宿主 `frps.exe` + 虚拟机 `frpc`） | 最优经典方案（QEMU 原生 QMP `hostfwd` + noVNC/xrdp + SSH） |
| :--- | :--- | :--- |
| **设计场景匹配度** | `frp` 为公网跨 NAT 内网穿透设计，本机宿主↔VM 通信引入额外守护进程与冗余转发跳数 | QEMU `libslirp` + QMP `hostfwd` 是本地虚拟化最原生的零拷贝边界转发机制 |
| **Windows 杀软兼容性** | `frps.exe` 极易被 Windows Defender / 火绒 / 360 误报为 `HackTool/FRP` 并静默隔离 | **零第三方穿透二进制**，仅包含纯净官方 QEMU 运行时，从根源消除杀软误报 |
| **端口热管理能力** | 需维护 `frps.toml` / `frpc.toml` 双端配置与 admin reload | 通过 QMP 直接执行 `hostfwd_add` / `hostfwd_remove`，**免重启秒级热增删** TCP/UDP 映射 |
| **计网学习直观性** | 私有隧道协议封装成黑盒，掩盖底层 NAT 逻辑 | 完整呈现教科书级的 **SLIRP NAPT/DNAT（10.0.2.0/24）**、**SSH 隧道**、**RFB (VNC)** 与 **RDP** 标准协议 |
| **公网外联扩展性** | 宿主强绑定 `frp` | 如用户进阶需要分享服务给公网，可在 Linux 虚拟机内自行 `sudo apt install frpc`，不受 Windows 杀软影响 |

### 最终采用的经典架构组合

1. **动态端口映射 —— QEMU 原生 SLIRP + QMP (`hostfwd_add` / `hostfwd_remove`) + 标准 SSH 隧道**
   - 依托内置 `libslirp` 用户态协议栈（网段 `10.0.2.0/24`，网关 `10.0.2.2`，DNS `10.0.2.3`，虚拟机 `10.0.2.15`）与 QMP 控制通道，在**不重启虚拟机**的前提下热增删 TCP/UDP 端口映射。
   - 默认仅绑定 `127.0.0.1:<host_port>` 保障安全；用户开启“局域网共享”后可显式绑定 `0.0.0.0:<host_port>`。
   - 同时完整保留标准 OpenSSH（`22` 端口），用户既可在 UI 点选配置 `hostfwd`，也可在学习计网时亲手实验经典的 `ssh -L`（本地转发）、`ssh -R`（远程转发）、`ssh -D`（SOCKS 动态代理）。

2. **图形桌面双引擎 —— 内嵌 `TigerVNC (RFB) + websockify + noVNC` 与原生 `xrdp (RDP) + mstsc.exe`**
   - **内嵌窗口模式（默认即开即用）**：复用 `claude-cage` 已验证的 `TigerVNC (:5901) + websockify (:6080) + noVNC` 方案，直接在应用标签页内渲染轻量 XFCE 桌面，支持自适应窗口缩放与剪贴板同步，无需外部软件。
   - **Windows 原生高清模式（进阶推荐）**：虚拟机同时预配 `xrdp (:3389)`，UI 一键映射本地端口并唤起 Windows 原生 `mstsc.exe` 直连，提供最高帧率、原生 HiDPI 缩放与双向剪贴板体验（长时间使用 Wireshark、Firefox 首选）。
   - **会话防冲突保护**：由 `tinsley-agent` 统一托管桌面会话切换，避免同一用户同时在 VNC 与 xrdp 下拉起两套 XFCE 会话导致 DBus 或 Firefox Profile 锁冲突。

3. **终端双通道 —— 内嵌多标签 `xterm.js` (WebSocket PTY) 与外部 Windows Terminal (`ssh.exe`)**
   - 应用内提供即开即用的多标签 `xterm.js` 终端（基于 Agent WebSocket PTY，支持自适应窗口大小、搜索与断线重连）。
   - 自动在 `%USERPROFILE%\.tinsley-vm\ssh\` 生成 `ed25519` 密钥对与免密配置，一键唤起 Windows Terminal (`wt.exe`) 或 PowerShell `ssh`。

---

## 3. 技术栈选型与对比（工程最优解）

本方案不迁就本地临时环境状态（缺失工具链在 M0 阶段按需补装即可），直接选择体积、性能、系统级 API 契合度与长期可维护性最优的技术栈：

- **宿主桌面壳层 + 核心引擎 + CLI**：**Tauri v2 + Rust (2024 Edition Workspace)**，前端复用 Windows 系统自带 WebView2。
- **宿主前端 UI**：**React 19 + TypeScript + Vite + Tailwind CSS + pnpm**，集成 `@xterm/xterm`、`@novnc/novnc`、Lucide 图标库与 `i18next`（中/英双语，默认中文）。
- **虚拟化底座**：内置裁剪版 **QEMU (`qemu-system-x86_64.exe`、`qemu-img.exe`、`libslirp`)**，优先启用 **WHPX** 硬件加速，兼容 **TCG** 软件模拟回退。
- **虚拟机系统与守护服务**：**Debian 13 (Trixie)** + **Python 3 `asyncio` (`aiohttp`) 轻量服务 `tinsley-agent`**。

| 评估维度 | Tauri v2 + Rust（本方案选定） | .NET 10 + Go（`claude-cage` 架构） | Electron + Node.js |
| :--- | :--- | :--- | :--- |
| **宿主程序本体体积** | 极小（桌面端 + CLI 合计约 12–15MB，复用 WebView2） | 较大（.NET 外壳 ~58MB + Go 后端 ~84MB，合计 ~142MB） | 很大（内嵌 Chromium + Node，约 150–200MB） |
| **常驻内存占用** | 极低（Rust 核心 ~20MB + WebView2 按页签按需占用） | 中等（双运行时 + GC） | 较高（多进程 Chromium） |
| **后端语言维护成本** | **单一 Rust Workspace** 统一承载桌面后端、核心库与 CLI | 需同时维护 C# (.NET) 与 Go 两套工程与 IPC 协议 | JS/TS 统一，但系统级原生能力弱 |
| **Windows 系统级能力** | 原生 Win32 crate 一等支持 Job Object、Named Mutex、WHPX 检测、异步 QMP 与流式哈希校验 | 支持良好，但跨 .NET/Go 边界需额外胶水层 | 需编写 C++/N-API 原生插件或调用大量外部子进程 |

---

## 4. 借力 `claude-cage` 的成熟工程实践清单

下表总结了从 `claude-cage` 借鉴的成熟工程模式以及针对 Tinsley-VM 的针对性改进：

| `claude-cage` 成熟实践 | Tinsley-VM 落地方式与优化改进 |
| :--- | :--- |
| `dependencies.json` 固定全部二进制 URL、SHA-256/512 与许可证 | 沿用 `dependencies.json`（锁定 QEMU 运行时、WebView2 引导器）与 `images-manifest.json`（锁定基础/桌面 qcow2 镜像） |
| `lima.yaml` 多镜像源共用同一摘要哈希（官方 / NJU / USTC） | 镜像清单提供官方 Release + 国内高校/镜像站多源同 SHA-256，并发探测首包延迟选最优源，支持 Range 断点续传与本地离线 `.qcow2` 导入兜底 |
| 程序与用户数据分离，卸载默认保留用户数据目录 | 程序按用户安装于 `%LOCALAPPDATA%\Programs\Tinsley-VM`（或自选非系统盘）；数据存放于 `%USERPROFILE%\.tinsley-vm\`，并支持将大容量镜像目录迁移至 D/E 盘 |
| 本地控制面仅绑定 `127.0.0.1` + Token + 单实例锁 | 控制口与 QMP 均严限 `127.0.0.1` 随机端口，强制 Bearer Token 鉴权，配合 `tinsley-vm.lock` 与 Windows Named Mutex 防止双开损坏磁盘 |
| `logs/events.jsonl` 结构化事件日志 | 统一输出结构化 JSONL 事件流（启动耗时、镜像下载、QMP 操作、异常堆栈），支持一键导出自动脱敏（剥离 Token/密码）的诊断包 |
| 幂等自动探测并优选 APT 源、处理代理干扰 | 首次开机自动对 USTC / TUNA / Aliyun / Debian 官方源测速切换；默认清理无效环境变量，并在设置页提供“一键同步宿主机代理（`10.0.2.2:<port>`）” |
| **优化改进**：运行时不再每次构造 `cidata.iso` 与跑 `cloud-init` | `cloud-init` 仅在离线构建母盘时使用；运行时改用 **QEMU `-fw_cfg`** 只读注入本次会话的 JSON 参数，虚拟机开机直入服务、启动更快且无临时 ISO 垃圾 |

---

## 5. 总体系统架构图与通信时序

### 5.1 系统分层架构

```mermaid
flowchart TD
    subgraph Host["Windows 宿主机 (Win10 22H2+ / Win11)"]
        UI["Tinsley-VM 桌面端 (Tauri v2 + React 19 + WebView2)"]
        CLI["tinsley.exe 命令行工具"]
        Core["tinsley-core (Rust: 镜像管理 / QEMU / QMP / 端口映射 / 日志 / 锁)"]
        Job["Windows Job Object (主进程退出强杀防残留)"]
        QEMU["内置 QEMU (qemu-system-x86_64.exe, WHPX / TCG + libslirp)"]
        ExtTools["外部原生客户端 (Windows Terminal ssh.exe / mstsc.exe)"]

        UI --> Core
        CLI --> Core
        Core --> Job
        Job --> QEMU
        UI -.->|"一键唤起"| ExtTools
    end

    subgraph Guest["Debian 13 虚拟机 (SLIRP NAT 10.0.2.15/24, 网关 10.0.2.2)"]
        FwCfg["fw_cfg 参数读取器 (/sys/firmware/qemu_fw_cfg)"]
        Agent["tinsley-agent (:7700, Python asyncio + Bearer Token)"]
        SSHD["OpenSSH Server (:22)"]
        VNC["XFCE4 + TigerVNC (:5901) + websockify (:6080)"]
        XRDP["xrdp + xorgxrdp (:3389)"]
        NetTools["计网工具与内核栈 (Wireshark / Firefox / nc / tcpdump / netns / nft)"]
        SysDisk["system.qcow2 (32GB 稀疏读写层)"]
        HomeDisk["home.qcow2 (32GB 独立 /home 数据盘)"]

        FwCfg --> Agent
        Agent --> VNC
        Agent --> XRDP
        Agent --> NetTools
    end

    Core -->|"QMP TCP (127.0.0.1:随机端口)"| QEMU
    UI -->|"HTTP/WS 经 hostfwd 127.0.0.1 -> :7700"| Agent
    UI -->|"noVNC WS 经 hostfwd 127.0.0.1 -> :6080"| VNC
    ExtTools -->|"SSH / RDP 经 hostfwd 127.0.0.1 -> :22 / :3389"| SSHD
    ExtTools -->|"RDP 经 hostfwd"| XRDP
    QEMU --> SysDisk
    QEMU --> HomeDisk
```

### 5.2 首次启动、配置注入与动态映射时序

```mermaid
sequenceDiagram
    participant U as 用户
    participant App as Tinsley-VM (Rust Core)
    participant Mirror as 多镜像源集群
    participant QEMU as QEMU (WHPX + QMP)
    participant Agent as Guest tinsley-agent

    U->>App: 完成向导（选择仅终端 / 轻量桌面版）
    App->>Mirror: 并发 Range 测速探活，选最快源
    Mirror-->>App: 断点续传下载 qcow2（流式 SHA-256 校验）
    App->>App: 创建 system.qcow2 (Overlay) 与 home.qcow2
    App->>App: 生成随机 Token / SSH 密钥并写入 runtime.json
    App->>QEMU: 启动虚拟机（绑定 Job Object + -fw_cfg + QMP + Agent hostfwd）
    QEMU->>Agent: 内核引导完成，systemd 拉起 tinsley-agent
    Agent->>Agent: 读取 fw_cfg 注入 Token / SSH 公钥，挂载 /home，优选 APT 源
    loop 健康检查轮询
        App->>Agent: GET /v1/healthz (Bearer Token)
    end
    Agent-->>App: 200 OK (就绪 + 监听端口快照)
    U->>App: 打开终端 / 打开桌面 / 新增 8080->80 映射
    App->>QEMU: QMP hostfwd_add net0 tcp:127.0.0.1:8080-:80
    QEMU-->>App: 映射即时生效
    App->>Agent: 建立 WS /v1/pty 或按需启动 noVNC / xrdp
```

### 5.3 虚拟机生命周期状态机

```mermaid
stateDiagram-v2
    [*] --> Uninitialized: 首次安装无本地镜像
    Uninitialized --> Downloading: 开始下载或导入校验镜像
    Downloading --> Stopped: 镜像校验通过并初始化双盘
    Downloading --> Error: 下载失败或哈希校验不匹配
    Stopped --> Starting: 点击启动 (拉起 QEMU + 轮询 healthz)
    Starting --> Running: Agent 就绪
    Starting --> Error: 启动超时或 WHPX 异常
    Running --> Stopping: 点击关机 (QMP system_powerdown)
    Stopping --> Stopped: 进程优雅退出 (超时 25s 后 QMP quit)
    Stopped --> Resetting: 重置系统盘 / 完全恢复出厂 / 切换桌面底座
    Resetting --> Stopped: 磁盘重建完成
    Error --> Stopped: 查看诊断日志并修复/重试
```

---

## 6. 分层镜像体系与双虚拟磁盘设计

### 6.1 分层只读基础镜像（qcow2 Backing Chain）

为同时兼顾“仅终端极速体验”与“完整轻量桌面 + Wireshark/Firefox”，镜像拆分为两层只读母盘，按需下载：

| 镜像层 | Backing 关系 | 预估压缩体积（zstd） | 包含内容 |
| :--- | :--- | :--- | :--- |
| `debian13-base-<ver>.qcow2`（必选） | 无（底层母盘） | ~350–450 MB | Debian 13 (Trixie) 精简内核 + `tinsley-agent` + `openssh-server` + 全套命令行计网工具 |
| `debian13-desktop-<ver>.qcow2`（可选） | 相对路径指向 `debian13-base-<ver>.qcow2` | ~650–850 MB | **增量层**：精简 XFCE4 + TigerVNC + noVNC/websockify + xrdp + **Wireshark** + **Firefox ESR** + `fonts-noto-cjk` + `fcitx5` 中文输入法 |

> [!TIP]
> **Wireshark 免 root 抓包开箱配置**：构建 `desktop` 镜像时自动启用 `wireshark-common` 非特权抓包（`dumpcap` 赋予 `cap_net_raw,cap_net_admin=eip`），并将默认用户 `tinsley` 加入 `wireshark` 用户组。用户打开桌面 Wireshark 即可直接捕获 `eth0`、`lo` 与自建虚拟网卡流量，无需危险地以 root 运行图形界面。

### 6.2 预装计网与系统工具完整清单

| 分类 | 预装软件包与核心命令 | 典型学习用途 |
| :--- | :--- | :--- |
| **L2 / L3 观测与诊断** | `iproute2` (`ip`/`ss`/`tc`/`bridge`), `net-tools` (`ifconfig`/`netstat`/`arp`/`route`), `iputils-ping`, `arping`, `traceroute`, `mtr-tiny`, `ethtool` | 查看网卡/MAC/ARP 缓存、路由表、路由追踪、链路参数与延迟抖动 |
| **L4 / L7 交互与服务调试** | `netcat-openbsd` (`nc`), `ncat`, `socat`, `curl`, `wget`, `telnet`, `lftp`, `dnsutils` (`dig`/`nslookup`), `whois`, `dnsmasq-base`, `nginx-light`, `iperf3` | 手工构造 TCP/UDP 会话、HTTP 报文、DNS 递归解析、搭建本地 Web/DHCP/DNS 实验靶标与带宽测速 |
| **抓包分析与安全探测** | `tcpdump`, `tshark`, `nmap`, `hping3`, `python3-scapy`（桌面层另含 `wireshark`, `firefox-esr`） | 命令行实时抓包过滤、协议字段解码、自定义组包发包、端口与服务探测、浏览器 DevTools 联动抓包 |
| **防火墙与虚拟网络进阶** | `nftables`, `iptables`, `conntrack`, `bridge-utils`（内核原生启用 `netns`、`veth`、`vxlan`、`netem`） | 实验 SNAT/DNAT、状态防火墙、模拟弱网丢包延迟、使用 `ip netns` 自由搭建多节点虚拟路由拓扑 |
| **日常开发与包管理** | `apt`（完整保留）、`sudo`（`tinsley` 免密）、`openssh-server`, `git`, `vim`, `nano`, `tmux`, `python3`, `python3-pip`, `bash-completion`, `ca-certificates` | 自由使用 `apt install` 安装任意新工具，编写网络脚本与实验记录 |

### 6.3 运行期双虚拟磁盘分离与无损切换

为保证用户日常安装软件自由且“玩坏系统也不丢个人数据”，虚拟机运行期挂载两块独立 VirtIO 虚拟盘：

- **系统盘 `vm/system.qcow2`（32GB 稀疏读写 Overlay）**：
  - `backing_file` 指向只读的 `debian13-base` 或 `debian13-desktop`；开机时 `tinsley-agent` 自动触发 `growpart` + `resize2fs` 扩展根分区至 32GB。
  - 承载一切系统配置变更与用户执行 `sudo apt install` 新增的软件包。
- **数据盘 `vm/home.qcow2`（32GB 稀疏独立 ext4 数据盘）**：
  - 首次开机由 Agent 自动格式化为 ext4、挂载至 `/home` 并初始化 `/home/tinsley` 默认目录与桌面快捷方式。
  - 持久保存用户的抓包 `.pcapng` 文件、实验脚本、代码仓库与 Firefox 书签配置。

**双粒度重置与模式无缝切换策略**：

| 操作 | 磁盘动作 | 数据影响 |
| :--- | :--- | :--- |
| **仅重置系统** | 删除并秒级重建 `system.qcow2` | `/home/tinsley` 个人文件**完整保留**；系统回到纯净出厂状态（用户手工 `apt` 装的包清除） |
| **完全恢复出厂** | 重建 `system.qcow2` 与 `home.qcow2` | 双盘清空，恢复至首次安装状态 |
| **仅终端 → 升级图形桌面** | 补下 `desktop` 增量层并重建 `system.qcow2` 指向 `desktop` 层 | `/home/tinsley` **无损保留**（也可在终端中直接 `apt` 自行安装其它桌面） |

### 6.4 母盘自动化构建流水线（`cargo xtask build-guest`）

母盘镜像在 Windows 开发机或 CI 中直接通过 `cargo xtask build-guest --variant base|desktop` 自动化生成，不依赖 Linux 宿主机或 Packer：

1. 按 `dependencies.json` 下载固定版本上游 Debian 13 `genericcloud-amd64` 镜像并校验 SHA-512。
2. `xtask` 启动临时本地 HTTP 服务提供 NoCloud `user-data` / `meta-data`，通过内置 QEMU 附加 `-smbios type=1,serial=ds=nocloud;s=http://10.0.2.2:<port>/` 引导自动装包、部署 `tinsley-agent` systemd 服务、配置 Wireshark 权限、禁用 `cloud-init` 并清理 apt 缓存与机器 ID 后自动关机。
3. 导出压缩母盘：
   - `base`：`qemu-img convert -c -O qcow2 -o compression_type=zstd raw-base.qcow2 debian13-base-<ver>.qcow2`
   - `desktop`（增量层）：先基于 `base` 启动装入桌面包，再用 `qemu-img convert -c -O qcow2 -o compression_type=zstd -B debian13-base-<ver>.qcow2 -F qcow2 ...` 生成纯增量层，并用 `qemu-img rebase -u -b debian13-base-<ver>.qcow2 -F qcow2` 将 backing 路径规范为相对文件名。
4. 自动计算 SHA-256、字节大小并更新 `images-manifest.json`。

---

## 7. QEMU 虚拟化生命周期、QMP 动态端口映射与进程安全

### 7.1 QEMU 标准启动参数模板

所有启动参数由 `tinsley-core` 中的强类型参数构造器生成（配有单元测试快照校验）：

```text
qemu-system-x86_64.exe
  -name tinsley-vm
  -machine q35
  -accel whpx,kernel-irqchip=off -accel tcg
  -cpu max
  -smp <2|4>
  -m <1536|3072>
  -vga none -display none
  -drive if=virtio,file=<DATA_DIR>\vm\system.qcow2,format=qcow2,discard=unmap
  -drive if=virtio,file=<DATA_DIR>\vm\home.qcow2,format=qcow2,discard=unmap
  -netdev user,id=net0,net=10.0.2.0/24,host=10.0.2.2,dns=10.0.2.3,dhcpstart=10.0.2.15,hostfwd=tcp:127.0.0.1:<AGENT_PORT>-:7700
  -device virtio-net-pci,netdev=net0,mac=52:54:00:12:34:56
  -fw_cfg name=opt/tinsley/runtime,file=<DATA_DIR>\vm\fw_cfg.json
  -qmp tcp:127.0.0.1:<QMP_PORT>,server=on,wait=off
  -serial file:<DATA_DIR>\vm\serial.log
  -pidfile <DATA_DIR>\vm\qemu.pid
```

- **默认资源配额**：仅终端模式默认 `2 vCPU / 1.5 GiB RAM`；图形桌面模式默认 `4 vCPU / 3 GiB RAM`（均可在设置中按主机内存动态调节）。
- **无盘参数注入 (`fw_cfg.json`)**：仅包含本次启动生成的随机 `agent_token`、宿主机 SSH 公钥、桌面默认模式与可选宿主机代理地址，虚拟机通过 `/sys/firmware/qemu_fw_cfg/by_name/opt/tinsley/runtime/raw` 只读读取，安全且零磁盘残余。

### 7.2 QMP 动态端口映射引擎（`PortForwardManager`）

- **规则数据模型**：
  ```json
  {
    "id": "pf-http-8080",
    "name": "Nginx 实验站",
    "protocol": "tcp",
    "bind_addr": "127.0.0.1",
    "host_port": 8080,
    "guest_port": 80,
    "auto_detected": false,
    "enabled": true
  }
  ```
- **运行时热增删**：通过 QMP 长连接发送 `human-monitor-command`：
  - 新增：`hostfwd_add net0 tcp:127.0.0.1:8080-:80`
  - 移除：`hostfwd_remove net0 tcp:127.0.0.1:8080`
- **内置冲突检查与安全护栏**：
  - 添加规则前先尝试在宿主机探测目标端口占用情况，占用时明确提示冲突进程或自动推荐空闲端口。
  - 切换 `bind_addr` 为 `0.0.0.0`（允许局域网设备访问虚拟机服务）时，弹出明确安全确认提示（提醒可能触发 Windows 防火墙授权弹窗）。
- **智能监听端口自动发现**：
  - `tinsley-agent` 周期扫描虚拟机内活跃监听套接字（解析 `/proc/net/tcp*`、`/proc/net/udp*` 与 `ss -tulnp` 进程名），排除系统内部端口（`7700`/`5901`）后回传宿主机。
  - 当用户在虚拟机内运行 `python3 -m http.server 8000` 或 `nc -lvnp 9000` 时，UI 顶部弹出轻提示：“检测到虚拟机正在监听 `:8000 (python3)`，是否一键映射到宿主机？”。

### 7.3 Windows 宿主可靠性与环境自检（`doctor`）

- **防进程泄漏**：创建带有 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 标志的 Windows **Job Object**，并将 `qemu-system-x86_64.exe` 纳入其中；即便主程序崩溃或被任务管理器强杀，操作系统内核也会自动清理 QEMU，绝不留下后台僵尸进程。
- **优雅关机与脏盘修复**：关机先发送 QMP `system_powerdown` 触发 Linux ACPI 正常落盘，最长等待 25 秒，超时后执行 QMP `quit` 兜底；若上次异常断电，启动前自动执行 `qemu-img check` 检查镜像一致性。
- **环境体检引擎（`tinsley doctor`）**：
  1. 校验 Windows 版本（要求 Win10 22H2 build 19045 及以上或 Win11）与架构（x64）。
  2. 校验可用磁盘空间（仅终端至少 4GB，桌面版建议 8GB 以上）与 WebView2 运行时状态。
  3. 校验 **WHPX（Windows Hypervisor Platform）** 是否启用；若未开启，提供清晰的一键管理员 PowerShell 开启命令指引（`dism /online /enable-feature /featurename:HypervisorPlatform /all /norestart`）并提示重启生效，同时允许用户先以 **TCG 软件模拟模式**（仅推荐终端模式）立即体验。
  4. 检测 **Win11 智能应用控制（SAC）** 或杀毒软件对 `qemu-system-x86_64.exe` 的拦截情况并给出排查指引。

---

## 8. 虚拟机内 `tinsley-agent` 与计算机网络可视化助学设计

### 8.1 `tinsley-agent` 接口契约

Agent 以 systemd 服务运行在虚拟机 `:7700` 端口，仅经由宿主机 `127.0.0.1:<AGENT_PORT>` 映射暴露，**所有端点强制校验 `Authorization: Bearer <token>`**：

| 端点 | 方法 / 协议 | 功能职责 |
| :--- | :--- | :--- |
| `/v1/healthz` | `GET` | 返回系统就绪状态、CPU/内存/磁盘占用、网卡流量计数器、桌面会话模式、当前活跃监听端口列表 |
| `/v1/pty` | `WebSocket` | 分配独立伪终端（`pty.openpty()`），以 `tinsley` 登录 shell 运行，支持 `resize` JSON 控制帧与多标签并发 |
| `/v1/exec` | `POST` | 非交互执行短命令（供一键换源、状态采集与辅助工具调用） |
| `/v1/desktop/start` · `stop` · `mode` | `POST` | 按需启动/停止 `tigervnc + websockify` 或 `xrdp`（互斥保护，纯终端模式下完全释放桌面内存） |
| `/v1/apt/mirror` | `POST` | 自动测速并切换 Debian 13 APT 软件源（USTC / TUNA / Aliyun / Debian 官方） |
| `/v1/network/proxy` | `POST` | 一键将宿主机代理（`http://10.0.2.2:<port>`）同步写入 `/etc/apt/apt.conf.d/` 与 shell 环境，或一键关闭 |
| `/v1/files` · `/v1/files/upload` · `/v1/files/download` | `GET` / `POST` | 浏览 `/home/tinsley` 目录、拖拽上传脚本/靶标文件、流式下载 `.pcapng` 抓包文件至 Windows |
| `/v1/capture/start` · `stop` | `POST` | 控制虚拟机网卡边界抓包录制（`tcpdump` 输出 `.pcapng` 到 `/home/tinsley/captures/`，供宿主机或虚拟机 Wireshark 分析） |

### 8.2 无大纲束缚的“计网透明可观测”特色功能

在取消死板课程大纲的同时，通过以下三项可视化工具让初学者一眼看透底层网络：

1. **实时网络拓扑透视看板（Live Network Topology）**
   - 在主界面的总览页动态绘制真实链路：`Windows 宿主机` ↔ `SLIRP 虚拟路由器 / NAT (网关 10.0.2.2 · DNS 10.0.2.3)` ↔ `Debian 虚拟机 eth0 (10.0.2.15/24)`。
   - 实时标注当前生效的每一条端口映射（DNAT 流向箭头）、网卡每秒收发字节数（RX/TX）以及虚拟机内正在监听的服务端口，直观理解“为什么宿主机访问 `127.0.0.1:8080` 会到达虚拟机 `10.0.2.15:80`”。
2. **一键边界抓包联动（Edge Packet Capture）**
   - 工具栏提供一键“开始抓包 / 停止并打开”开关，基于虚拟网卡边界抓取真实以太网帧并保存为标准 `.pcapng`，既可在桌面版直接用虚拟机内 **Wireshark** 打开，也可一键导出到 Windows 宿主机。
3. **可折叠计网速查抽屉（Cheat Sheet Drawer）与进阶 Netns 自由沙箱**
   - 终端侧边栏内置可随时隐藏的轻量速查卡片（不强制展示、不打分），汇总常用实验命令模板：
     - `nc` 简易聊天 / 传文件 / 端口连通测试；
     - `tcpdump` 常用 BPF 过滤表达式（ARP / ICMP / TCP 三次握手 / DNS / HTTP）；
     - `dig +trace` DNS 迭代解析观测；
     - `ip netns` + `veth` + `bridge` 进阶命令模板（想学路由器转发、子网划分、ARP 欺骗或 NAT 原理时，可直接在虚拟机内自由搭出多台虚拟主机与虚拟交换机！）。

---

## 9. 桌面客户端 UI 模块规划

客户端默认中文界面，支持一键切换英文，采用清晰简洁的左侧导航布局：

1. **首次启动向导（Setup Wizard）**：自动运行环境体检 → 选择镜像模式（仅终端极速版 ~380MB / 轻量桌面全功能版 ~1.1GB）与 CPU/内存配额 → 多源并发测速下载与实时哈希校验进度 → 自动初始化并进入主界面。
2. **总览与网络透视页（Overview & Network Map）**：电源控制栏（启动 / 优雅关机 / 重启 / 仅重置系统）、CPU/RAM/磁盘实时仪表盘、宿主机↔SLIRP↔VM 交互式网络拓扑透视图。
3. **终端工作区（Terminal）**：多标签 `xterm.js` 终端、字体/配色调节、右侧可折叠计网命令速查抽屉、顶部“在 Windows Terminal 中打开 SSH”快捷按钮。
4. **图形桌面工作区（Desktop）**：
   - 桌面镜像已就绪时：直接内嵌 `noVNC` 自适应画布，顶部工具栏提供分辨率自适应、剪贴板面板、发送组合键（`Ctrl+Alt+Del`）、快捷启动 Wireshark/Firefox，以及“使用 Windows 远程桌面 (RDP) 高清打开”按钮。
   - 当前若为仅终端镜像：展示清晰的模式对比与一键“在线下载桌面层并无缝升级（保留 `/home` 文件）”入口。
5. **端口映射页（Port Mapping）**：映射规则表格、新增 TCP/UDP 规则弹窗、常用预设模板（HTTP 80/8080、HTTPS 443、SSH 22、nc 自定义监听）、顶部“虚拟机新监听端口自动发现”一键映射卡片、局域网共享 (`0.0.0.0`) 开关。
6. **文件互传页（Files）**：类资源管理器视图浏览 `/home/tinsley`，支持文件拖拽上传与 `.pcapng` 抓包文件一键导出到 Windows 桌面。
7. **设置与维护页（Settings）**：CPU/内存调节、镜像存储目录自定义迁移（避免占用 C 盘）、APT 国内源一键测速与宿主机代理同步、仅重置系统 / 完全恢复出厂、中英文切换、一键导出脱敏诊断包。

---

## 10. 仓库目录结构与数据目录规范

### 10.1 源码仓库结构（`Tinsley-VM/`）

```text
Tinsley-VM\
├── Cargo.toml                        # Rust Workspace 根配置
├── dependencies.json                 # 固定版本二进制依赖清单（QEMU、WebView2、上游 Debian URL + SHA256/512 + License）
├── images-manifest.json              # 发布的 base / desktop qcow2 多源镜像清单与校验哈希
├── docs\ARCHITECTURE.md              # 本架构与系统设计文档
├── crates\
│   ├── tinsley-core\                  # 核心引擎库（UI 与 CLI 共享）
│   │   └── src\
│   │       ├── paths.rs              # 程序目录与用户数据目录解析
│   │       ├── config.rs             # config.json 持久化配置与端口映射规则
│   │       ├── secrets.rs            # 运行时 Token 与 SSH ed25519 密钥生成管理
│   │       ├── events.rs             # 结构化 JSONL 事件日志与脱敏诊断包打包
│   │       ├── lock.rs               # 单实例 Named Mutex 与锁文件
│   │       ├── doctor.rs             # Win10/11 版本、WHPX、WebView2、SAC、磁盘环境体检
│   │       ├── downloader.rs         # 多镜像源并发测速、Range 断点续传、流式 SHA-256 校验与本地导入
│   │       ├── qemu.rs               # QEMU 参数构造、Overlay 磁盘管理、Job Object 进程守护
│   │       ├── qmp.rs                # QMP 异步协议客户端与动态 hostfwd_add / hostfwd_remove
│   │       └── agent_client.rs       # 与虚拟机 tinsley-agent 通信的 HTTP/WS 客户端
│   └── tinsley-cli\                   # 独立命令行工具（tinsley.exe：doctor / image / vm / port / ssh / exec）
├── app\
│   ├── src-tauri\                    # Tauri v2 宿主壳层（Tauri Commands、系统托盘、Updater）
│   └── ui\                           # React 19 + TypeScript + Vite + Tailwind (pnpm)
│       └── src\
│           ├── pages\                # Wizard / Overview / Terminal / Desktop / Ports / Files / Settings
│           ├── components\           # NetworkMap / XtermTabs / NoVncCanvas / CheatSheetDrawer
│           └── i18n\                 # zh-CN / en-US 语言包
├── guest\
│   ├── agent\                        # 虚拟机内 Python 3 asyncio 守护服务 (tinsley-agent) 与 pytest 测试集
│   └── image\                        # Debian 13 母盘构建脚本（packages-base.txt / packages-desktop.txt / user-data.tpl / finalize.sh）
├── xtask\                            # 研发自动化工具（cargo xtask fetch-runtime / build-guest / bundle）
└── runtime\                          # 不入 git：由 xtask fetch-runtime 拉取校验生成的裁剪版 QEMU 运行时
```

### 10.2 用户数据目录规范（`%USERPROFILE%\.tinsley-vm\`）

卸载程序默认完整保留此目录；大容量镜像目录（`images\` 与 `vm\`）支持在设置页迁移至 D/E 等非系统盘：

| 相对路径 | 职责说明 |
| :--- | :--- |
| `config.json` | 硬件配额、镜像模式、APT 源与代理偏好、持久化端口映射规则、自定义存储目录 |
| `secrets.json` | 当前用户私有权限保存的 VNC/RDP/用户访问凭证（不写入诊断包） |
| `tinsley-vm.lock` | 实例锁与当前活跃 PID 元信息 |
| `images\debian13-base-<ver>.qcow2` | 只读基础母盘镜像 |
| `images\debian13-desktop-<ver>.qcow2` | 只读轻量图形桌面增量母盘（按需下载） |
| `vm\system.qcow2` | 32GB 稀疏系统读写 Overlay 盘 |
| `vm\home.qcow2` | 32GB 稀疏独立 `/home` ext4 数据盘 |
| `vm\fw_cfg.json` · `vm\runtime.json` | 本次运行动态生成的配置注入文件与端口状态文件 |
| `vm\serial.log` · `vm\qemu.pid` | 虚拟机内核串口输出日志与进程 PID |
| `ssh\id_ed25519` · `ssh\config` | 免密外部终端 SSH 密钥与客户端配置 |
| `downloads\*.part` | 断点续传临时下载分片 |
| `captures\*.pcapng` | 导出到宿主机的抓包文件目录 |
| `logs\events.jsonl` | 结构化 JSONL 运行事件日志 |

---

## 11. 分阶段实施里程碑（MVP 路线图）与验证标准

每个里程碑均独立闭环、可单独运行测试验收：

| 里程碑 | 核心交付内容 | 验收标准 |
| :--- | :--- | :--- |
| **M0：环境就绪与工程骨架** `[✅ M0 Passed]` | 安装/激活 Rust stable 工具链；初始化 Workspace、`tinsley-core`、`tinsley-cli`、Tauri v2 + React UI 骨架；实现 `cargo xtask fetch-runtime` 自动拉取并校验裁剪版 QEMU | `cargo test`、`pnpm build` 全部通过；`tinsley doctor` 正常输出环境体检报告；内置 `qemu-system-x86_64.exe --version` 执行成功 |
| **M1：多源下载器与分层母盘构建** `[✅ M1 Passed]` | 实现多源并发测速 + Range 断点续传 + 流式 SHA-256 校验 + 本地导入模块；完成 `guest/image` 与 `cargo xtask build-guest` 产出 `base` 与 `desktop` 双层 qcow2 | 下载器单元测试通过（本地 Mock HTTP 模拟断线续传、源失效切换、哈希错误拒绝）；成功产出可引导的 `base` 与 `desktop` 镜像与清单 |
| **M2：QEMU/WHPX 引擎与 Agent 终端闭环** `[✅ M2 Passed]` | 实现双盘 overlay 创建、`fw_cfg` 免 ISO 注入、Job Object 防残留、优雅启停、双粒度重置、自适应换源、SSH 免密生成与 `tinsley-agent` WebSocket PTY 终端 | `tinsley vm start` 60 秒内进入 ready（WHPX）；应用内 `xterm.js` 与外部 `ssh` 均可秒连；`sudo apt update && sudo apt install -y htop` 成功；强杀主进程后无 QEMU 残留 |
| **M3：QMP 动态端口映射与双引擎桌面** `[✅ M3 Passed]` | 实现 QMP `hostfwd_add/remove` 热更新、监听端口自动发现、内嵌 `noVNC` 桌面、一键拉起 `mstsc.exe` RDP、Wireshark 免 root 抓包与 Firefox 验证 | 虚拟机内运行 `python3 -m http.server 8000` 自动被发现，一键映射后宿主机 `curl 127.0.0.1:8000` 通畅；内嵌 noVNC 与原生 RDP 均可流畅打开 Wireshark 抓包与 Firefox |
| **M4：完整 UI、网络透视看板与文件互传** `[✅ M4 Passed]` | 完成首次启动向导、实时网络拓扑透视看板、一键边界抓包导出、终端计网速查抽屉、文件拖拽互传、代理同步、脱敏诊断包与中英双语 | 手动端到端完整走通：首次向导 → 仅终端升级桌面层（`/home` 文件完好）→ 抓包导出 `.pcapng` → 一键重置系统 |
| **M5：Windows 安装包打包与发布保障** `[✅ M5 Packaged & Verified]` | Tauri NSIS 按用户静默安装包打包、WebView2 引导集成、升级保留用户数据与卸载策略验证；可选 **MSIX 打包与 Microsoft Store / 开发者发布管线（`packaging/msix/`、`cargo xtask package-msix`、`makeappx.exe`/`signtool.exe`）** | 在干净 Windows 用户账户下从零双击安装并完整走通首次启动到打开桌面与 Wireshark；MSIX 包通过 `makeappx.exe` 结构与清单校验 |

---

## 12. 风险评估与工程对策

> [!WARNING]
> 以下三类问题是 Windows 本地虚拟化软件落地最常见的体验阻塞点，本方案已在架构层前置了兜底机制：

1. **宿主机未开启 WHPX / BIOS 硬件虚拟化**
   - **对策**：`tinsley doctor` 在首次向导即精确检测 WHPX 状态，提供一键复制/提权执行的 `dism` 开启指令及重启引导；未开启前仍允许以 `-accel tcg` 降级启动终端模式（同时在 UI 明确提示 TCG 模式下运行图形桌面会较慢，建议开启 WHPX 后使用桌面）。
2. **Win11 智能应用控制（SAC）或杀软拦截未签名可执行文件**
   - **对策**：架构层面已彻底移除高误报组件 `frps.exe`，仅携带官方来源且附带 SHA-256 校验的纯净 QEMU 二进制；`doctor` 启动前核对二进制完整性，若检测到系统策略阻断（如 `ERROR_ELEVATION_REQUIRED` / SAC 拒绝执行），直接展示具体解除/白名单指引；正式发布阶段配合代码签名证书彻底消除拦截。
3. **国内网络环境下载大容量镜像或 `apt install` 速度慢**
   - **对策**：镜像下载支持多源并发测速自动择优、断点续传，并保留“手动导入本地 `.qcow2` 文件（同样严格校验 SHA-256）”的离线通道；虚拟机内首次开机自动测速切换国内高校/云厂商 Debian 13 镜像源，且设置页提供一键同步宿主机本地代理端口（`http://10.0.2.2:<port>`）的能力。
