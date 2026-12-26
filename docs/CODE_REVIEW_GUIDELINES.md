# Code Review Guidelines（代码审查规范）

由于 **Tinsley-VM** 同时涉及 **Windows 宿主系统级 Win32 FFI**、**QEMU 虚拟化进程管理**、**Linux Guest 特权守护进程** 与 **Tauri v2 WebView2 桌面端**，所有 Pull Request 在合入 `main` 前均需严格执行本规范。

---

## 1. 严重度分级与合入红线

| 级别 | 定义 | 合入策略 |
| :---: | :--- | :--- |
| **P0（Release Blocker / 阻塞合入）** | 数据损坏或丢失（如错误删盘/破坏 `home.qcow2`）、命令注入/路径穿越/权限提升/Token 泄漏、QEMU 僵尸进程或死锁、核心功能 100% 不可用 | **一票否决**：必须在本 PR 内彻底修复并补充对应单元测试后方可合入 |
| **P1（Important / 发布前必修）** | 边界异常处理缺失、跨层 DTO/协议字段漂移、非原子写盘、UI 活跃会话意外销毁、破坏性操作缺少二次确认、未校验的外部配置 | 原则上在本 PR 修复；若因范围拆分确需延后，必须创建跟踪 Issue 并标记 `P1-important`，且不得在未解决前发布新 Tag |
| **P2（Non-blocking / 非阻塞建议）** | 性能优化、结构简化、辅助注释或文案润色 | 不阻塞合入，由作者决定采纳或记录为后续改进项 |

---

## 2. 五维安全与工程审查清单（All PRs Mandatory）

### 维度 A：宿主安全与隔离边界
- **防代理泄漏**：所有连接 `127.0.0.1` 的 HTTP/WS 客户端（如 `AgentClient`）必须显式禁用系统/环境变量代理（`.no_proxy()`），严禁把 `Bearer` Token 发往第三方代理。
- **防局域网误暴露**：端口映射 `bind_addr` 必须经 `std::net::IpAddr` 严格解析；凡非 loopback（含 `""`、`0.0.0.0`、`::`、局域网 IP）一律视为局域网暴露，必须经过显式二次确认，严禁绕过或在 IPC 层硬编码 `confirm = true`。
- **脱敏彻底**：`events.rs` 诊断包必须同时覆盖原始日志文件、JSON 转义字符串与 `runtime.json` 的 `error_message`；VM 停止时必须清理 `fw_cfg.json` 与活跃 `agent_token`。
- **Win32 子进程与 DLL 安全**：Windows 下加载系统 DLL（如 `WinHvPlatform.dll`）必须带 `LOAD_LIBRARY_SEARCH_SYSTEM32`；子进程必须设置 `CREATE_NO_WINDOW` 且通过直接 argv 传递参数，禁止经 `cmd /C` 拼接路径；QEMU key=value 路径中的 `,` 必须转义为 `,,`。

### 维度 B：生命周期、并发与原子性
- **单实例与锁序**：涉及磁盘或 VM 状态变更的操作必须持有一致锁序（`InstanceLock` + `lifecycle_lock`），不得嵌套自死锁；Win32 Mutex 禁止跨线程 `ReleaseMutex`。
- **无僵尸进程**：VM 启动（QMP 连接 / `/v1/healthz` 等待）任何一步失败必须立即终止 QEMU 并清理状态；窗口关闭（`RunEvent::ExitRequested`）须先优雅 `system_powerdown` 再释放 `JobObject`。
- **原子写入与下载校验**：关键 JSON 落盘使用唯一临时文件 + `MoveFileExW` 原子替换；镜像下载器必须校验标准 64 位 hex SHA-256、校验 HTTP `206 Content-Range` 起始偏移、支持坏源故障转移并设置合理 `read_timeout`。

### 维度 C：只读安装目录兼容（Portable / NSIS / MSIX）
- 严禁向 `<exe_dir>`（MSIX `WindowsApps` 只读目录或提权目录）写入任何文件；所有运行时状态必须落在 `%USERPROFILE%\.tinsley-vm\`（或 `TINSLEY_DATA_DIR`）。
- 存储目录迁移必须校验目标目录不与源目录互为父子嵌套，且保持 `system.qcow2` 相对 `../images/<file>` backing 链完整。

### 维度 D：虚拟机权限最小化（Guest Stack）
- `/v1/exec`、`/v1/pty`、Wireshark、Firefox 与 `/v1/files/upload` 产出物必须以非特权用户 `tinsley`（保留 `sudo` 与 `wireshark` 组）运行/归属，禁止以 `root` 运行图形桌面应用。
- `/v1/files*` 遍历必须使用 `lstat()`，妥善处理悬空或越界符号链接（不得 HTTP 500 或导致目录 404）。
- 传入 `tcpdump` 等系统命令的接口名与 BPF 过滤表达式必须经过严格白名单校验、`shlex.split` 拆分及 `--` 选项终结，防止 `-` 选项注入。

### 维度 E：跨层契约与前端健壮性
- 确认 Rust DTO、Tauri Command、`app/ui/src/lib/ipc.ts` 与 `guest/agent` 四端严格对齐 [architecture-contracts.md](architecture-contracts.md)。
- 前端切换导航页签不得销毁活跃的 `xterm.js` PTY 或 `noVNC` 会话；组件卸载时必须先置空 WebSocket 回调再 `close()`；异步操作必须具备可见错误反馈与加载保护。

---

## 3. PR 规范与高风险区签核

- **PR 体积建议**：单次 PR 有效代码改动建议不超过 **400 行**（排除锁文件与测试样本），混合大型重构与功能新增应拆分为多个 PR。
- **高风险变更**：涉及以下区域的 PR 需经核心维护者做深度架构/安全复审后方可合入：
  - `crates/tinsley-core/src/{arch,job_object,qmp,lock,manager,downloader}.rs`
  - `guest/agent/tinsley_agent/{auth,pty_shim,files,capture,desktop}.py`
  - `packaging/msix/`、`xtask/` 与 `.github/workflows/`
