# Tinsley-VM

Windows x64 本地多发行版 Linux 网络与安全实验虚拟机（Tauri v2 · Rust · QEMU 11.1/WHPX · `libslirp` · Python Guest Agent）。

> **Pre-release**：当前预发布版本为 **`v0.3.0-beta.1`**；正式版 `v0.3.0` 已完成发布前代码与安全审计，正等待接入 SignPath Foundation 开源代码签名证书后发布。

---

## 界面预览

| 环境概览 · 浅色 | 部署向导 · 深色 |
| :---: | :---: |
| ![环境概览 · 浅色](docs/screenshots/overview-light.png) | ![部署向导 · 深色](docs/screenshots/wizard-dark.png) |
| Web 终端 (Zsh) · 深色 | 端口转发与 Toast 反馈 · 深色 |
| ![Web 终端 (Zsh) · 深色](docs/screenshots/terminal-dark.png) | ![端口转发与 Toast 反馈 · 深色](docs/screenshots/ports-dark.png) |

---

## 核心能力

- **五发行版自动装机与隔离存储**：`debian13` / `ubuntu2404` / `centos_stream9` / `fedora42` / `kali`。通过官方校验和拉取（支持直连/代理切换与 Range 断点续传）或离线导入镜像，本地 NoCloud HTTP 种子服务自动注入 Guest Agent 与工具包。每实例独占 `vm/<id>/{system,home}.qcow2`。
- **并发多实例与部署队列**：真多 VM 并发运行（`switch_instance` 不中断后台运行实例）；应用级 FIFO 部署队列（跨页面持久、实时日志流、取消/重试）。
- **VMware 风格高级网络**：每实例独立配置 `nat`（SLIRP 共享宿主机出口）、`sandbox`（SLIRP `restrict=on` 断外网隔离）、`custom_lan`（自定义 RFC1984 `/24` 段与静态 IP、冲突检测、本机 UDP 二层学习交换机跨 VM 互通）；支持 QMP `hostfwd_add`/`hostfwd_remove` 热增删转发与 `/proc/net` 监听端口自动发现。
- **工具包与任意软件包安装**：内置 `net_core`、`packet_sec`、`web_lab`、`dev_build`、`desktop` 五组跨 `apt`/`dnf` 工具包；支持单工具点选及包管理器在线搜索/安装任意包（严格正则校验 + `--` 参数分隔）。
- **终端、桌面与文件**：默认 `zsh`（自动补全、语法高亮、`fzf`、`vcs_info`），内嵌多标签 `xterm.js`（`@xterm/addon-search`、`web-links`、10k 回滚、命令示例抽屉）与原生 Windows Terminal SSH；内嵌 `noVNC` XFCE4 桌面 + 原生 `mstsc.exe` RDP；支持文件浏览/传输与边界 `tcpdump` `.pcapng` 抓包导出。
- **账号、诊断与双主题 UI**：创建时可自定义 Linux 用户名与 `root` 密码（缺省 `Tinsley-VM-[Model]-[N]` 与 16-hex CSPRNG 密码，支持运行中同步修改 `root` 密码）；实时 `Host / Guest / Serial` 日志脱敏与 6 类故障诊断卡片（一键提权开启 WHPX、代理探测、缓存清理、诊断包导出）；Paper & Cobalt Atelier / Midnight Coat & Brass 双主题，全局 Toast 与进行中反馈。

| 发行版 ID | 系统 | 包管理器 | 镜像来源 |
| :--- | :--- | :--- | :--- |
| `debian13` | Debian 13 (Trixie) | `apt` | Release 预构建 / GenericCloud |
| `ubuntu2404` | Ubuntu 24.04 LTS | `apt` | TUNA / USTC / 官方 |
| `centos_stream9` | CentOS Stream 9 | `dnf` | CentOS 官方 |
| `fedora42` | Fedora Cloud 42 | `dnf` | TUNA / USTC / 官方 |
| `kali` | Kali Linux (Rolling) | `apt` | Kali 官方 `.tar.xz` → `qcow2` |

工具包：`net_core`（`iproute2`/`nc`/`socat`/`dig`/`iperf3`/`nftables`/`curl`）· `packet_sec`（`tcpdump`/`tshark`/`nmap`/`hping3`/`scapy`）· `web_lab`（`nginx`/`dnsmasq`/`lftp`/`jq`/`python3-pip`）· `dev_build`（`git`/`vim`/`tmux`/`build-essential`/`gcc`/`python3-venv`）· `desktop`（XFCE4/TigerVNC/noVNC/`xrdp`/Wireshark/Firefox）。

---

## 架构与实现

```mermaid
flowchart LR
    subgraph Host["Windows Host (x64)"]
        UI["Tauri v2 + React 19 (WebView2)"]
        CLI["tinsley.exe"]
        Core["tinsley-core (VmManager / QMP / lan_hub)"]
        Job["Win32 JobObject"]
        QEMU["QEMU 11.1 (WHPX / TCG + libslirp)"]
        UI --> Core
        CLI --> Core
        Core --> Job --> QEMU
    end

    subgraph Guest["Linux Guest"]
        FwCfg["qemu_fw_cfg (opt/tinsley/runtime)"]
        Agent["tinsley-agent (:7700 + virtio-serial)"]
        SSHD["OpenSSH (:22)"]
        GUI["Xvnc+noVNC / xrdp"]
        FwCfg --> Agent
        Agent --> GUI
        Agent --> SSHD
    end

    QEMU <-->|"QMP / SLIRP hostfwd"| Core
    QEMU <-->|"org.tinsley.agent (NDJSON v1)"| Core
    QEMU <-->|"127.0.0.1 UDP L2 switch"| Core
```

- **并发与锁分层（`crates/tinsley-core/src/manager.rs`）**：`sessions: HashMap<String, LiveSession>` 支持多 VM 并行运行。使用 `storage_lock: RwLock<()>`（仅迁移与出厂重置加写锁）、`provision_lock`、`instance_locks`（按实例隔离启停/删除/重置）、`config_write_lock`（串行化 `mutate_config` 并同步刷新指纹缓存），以及引用计数 `transient_lock`（`TransientLockGuard`），确保装机/下载不阻塞其他实例的 `stop` / `switch`。进程退出由 Win32 `JobObject`（`KILL_ON_JOB_CLOSE`）回收 QEMU。
- **启动、存储与热更新**：双盘隔离（`system.qcow2` 相对路径 backing overlay + `home.qcow2`）；运行时通过 `-fw_cfg` 注入会话配置（令牌、网络拓扑、凭据、公钥），无需重复构建 ISO；Direct Kernel Boot 缓存 `boot/{vmlinuz,initrd.img,boot.json}`（`sha256` 校验 + cmdline 去重），异常时单次自动回退 Firmware；启用 `virtio-balloon-pci`（`free-page-reporting=on` + `deflate-on-oom=on`）与 60s 空闲内存回收；启动后通过 `argv` + 原子 `fsync` + `os.replace` 按 `EMBEDDED_AGENT_REV` 热同步 Guest Agent。
- **网络与端口转发（`qmp.rs`, `lan_hub.rs`）**：SLIRP 默认绑定 `127.0.0.1`（`0.0.0.0` 强制二次确认），`parse_hostfwd_remove_output` 兼容 QEMU 11.1 HMP 成功/幂等返回；`sandbox` 强制 `restrict=on` 并禁用代理与自动测速；`custom_lan` 由进程内 `LanHub`（仅监听 `127.0.0.1` UDP、校验注册源端口、忽略 `WSAECONNRESET`）做按 segment 隔离的二层转发。
- **推送遥测与安全边界**：`virtio-serial`（`org.tinsley.agent`）推送 NDJSON v1 帧，经 `hmac.compare_digest` 鉴权后按 `250ms` 节流发出 `tinsley://snapshot`（严格单调 `seq` 合并 + `15s` 轮询兜底）。私密文件（`secrets.json`、`fw_cfg.json`、SSH 私钥）施加 Windows `icacls` NTFS ACL；日志、串口与诊断包统一剥离 ANSI 并脱敏凭据；软件包名双向正则校验（`^[A-Za-z0-9][A-Za-z0-9.+_-]{0,127}$`），无 shell 调用；`Xterm` 仅放行 `http:` / `https:` 链接。
- **统一命名规范**：全仓已彻底移除 `0.3.0` 之前历史命名残留，统一采用 `%USERPROFILE%\.tinsley-vm\`、`tinsley-vm.exe`、`tinsley.exe`、`tinsley-agent`、`tinsley-core`、`org.tinsley.vm` 与 `tinsley://`。NSIS 钩子 [app/src-tauri/nsis/hooks.nsh](app/src-tauri/nsis/hooks.nsh) 仅负责安装前依赖检测与强校验。

> 完整设计见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) 与 [docs/architecture-contracts.md](docs/architecture-contracts.md)。

---

## 安装与下载

前往 [GitHub Releases](https://github.com/Asanagl/Tinsley-VM/releases) 下载并配合 `SHA256SUMS.txt` 校验：

| 形态 | 文件名 | 说明 |
| :--- | :--- | :--- |
| NSIS（推荐） | `Tinsley-VM_<ver>_x64-setup.exe` | 按当前用户安装；数据默认位于 `%USERPROFILE%\.tinsley-vm\` |
| Portable | `Tinsley-VM_v<ver>_x64-portable.zip` | 解压即用；运行 `Launch-Portable-LocalData.cmd` 可隔离至 `./data/` |
| MSIX | `Tinsley-VM_<ver>_x64.msix` | 附带 `tinsley.exe` 执行别名（见 [packaging/msix/README-MSIX-PUBLISH.md](packaging/msix/README-MSIX-PUBLISH.md)） |

---

## CLI 速查（`tinsley.exe`）

```powershell
tinsley doctor --json
tinsley instance ls
tinsley instance create --distro kali --name kali-lab --toolkits net_core,packet_sec --packages tree,jq
tinsley instance use kali-lab
tinsley vm start --instance kali-lab
tinsley vm stop --instance kali-lab    # 或 --all
tinsley net show
tinsley net set --mode sandbox --ip 10.0.2.25
tinsley shell setup-zsh
tinsley pkg search htop --limit 5
tinsley pkg install --pkg tree
tinsley port add --name ssh-live --host 10022 --guest 22
tinsley port toggle <id> --enabled false
tinsley port rm <id>
tinsley diagnose --json
tinsley diag -o tinsley-diag.zip
```

---

## 构建与测试

依赖：Windows 10 22H2+/11 x64、Rust `stable-x86_64-pc-windows-msvc`、MSVC 2022 + Windows SDK `10.0.26100.0`、Node 24 + `pnpm` 11、Python 3.11+。

```powershell
cargo xtask fetch-runtime
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p tinsley-cli

python -m pip install -e "./guest/agent[dev]"
pytest -v guest/agent/tests

pnpm --dir app/ui install --frozen-lockfile
pnpm --dir app/ui test
pnpm --dir app/ui build

node app/ui/node_modules/@tauri-apps/cli/tauri.js build --bundles nsis
cargo xtask package-portable --version 0.3.0
cargo xtask package-msix --version 0.3.0.0 --self-sign-dev
cargo xtask package-qemu-runtime
```

---

## Code Signing Policy / 代码签名政策

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

本项目的免费 Windows 代码签名服务由 [SignPath.io](https://signpath.io/) 提供，代码签名证书由 [SignPath Foundation](https://signpath.org/) 签发。

### Team Roles / 团队角色

- **Committers & Reviewers / 提交者与审查者**：[`@Asanagl`](https://github.com/Asanagl)（及经批准的 PR 维护者）。所有代码与发布配置变更均通过 Issue → Pull Request → GitHub Actions CI → 独立审计流程合入 `main`。
- **Approvers / 签名审批者**：[`@Asanagl`](https://github.com/Asanagl)。所有 GitHub 账户与 SignPath 审批账户均强制启用双重认证（2FA）。

### Signing Scope / 签名范围

- 仅对本仓库源代码经 GitHub Actions（`.github/workflows/release.yml`）直接构建的原创产物签名：`tinsley-vm.exe`、`tinsley.exe`、`Tinsley-VM_<ver>_x64-setup.exe` 以及（配置后）`.msix`。
- 第三方上游二进制（如内置 QEMU 运行时）**不会**提交至 SignPath 签名。

### Privacy & Uninstall Policy / 隐私与卸载说明

- **隐私**：零遥测、零后台统计、零广告或隐蔽联网行为；所有网络请求仅在用户主动操作或开启设置时触发（下载 Linux 官方云镜像、虚拟机内 APT/DNF 包管理、以及向 GitHub Releases 检查更新）。
- **卸载**：提供标准每用户 NSIS 卸载程序，已注册至 Windows「设置 → 应用 → 已安装的应用」，卸载时不会静默残留后台服务。

---

## 相关文档与许可证

- [CHANGELOG.md](CHANGELOG.md) · [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) · [docs/architecture-contracts.md](docs/architecture-contracts.md) · [docs/CODE_SIGNING.md](docs/CODE_SIGNING.md) · [docs/CODE_REVIEW_GUIDELINES.md](docs/CODE_REVIEW_GUIDELINES.md) · [CONTRIBUTING.md](CONTRIBUTING.md) · [SECURITY.md](SECURITY.md)
- 源码采用 [MIT License](LICENSE)；内置 QEMU 遵循 `GPL-2.0-or-later`，各 Linux 镜像遵循各自上游协议。
