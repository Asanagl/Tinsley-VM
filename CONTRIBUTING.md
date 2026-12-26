# Contributing to Tinsley-VM

感谢你关注并考虑为 **Tinsley-VM** 贡献代码、文档或问题反馈！在提交 Issue 或 Pull Request 前，请阅读以下协作规范。

---

## 1. 分支策略（GitHub Flow）

- `main` 为受保护主分支，始终保持可编译、可测试、可打包状态，**禁止直接向 `main` 强推（Force Push）**。
- 所有开发工作请从最新的 `main` 拉取独立分支，并按语义前缀命名：
  - `feat/<topic>`：新功能（如 `feat/netns-presets`）
  - `fix/<issue-id>-<slug>`：缺陷修复（如 `fix/42-qmp-reconnect`）
  - `docs/<topic>`：文档更新
  - `refactor/<topic>`：重构（不改变外部契约）
  - `chore/<topic>`：构建脚本、CI、依赖维护

---

## 2. 提交信息规范（Conventional Commits）

所有 Commit 标题和 PR 标题需遵循 [Conventional Commits](https://www.conventionalcommits.org/)：

```text
<type>(<scope>): <concise imperative summary>
```

- **`type`**：`feat` | `fix` | `docs` | `refactor` | `perf` | `test` | `build` | `ci` | `chore`
- **`scope`**：`core` | `cli` | `tauri` | `ui` | `agent` | `image` | `xtask` | `msix` | `docs`
- 示例：
  - `fix(agent): ensure uploaded files are owned by tinsley user`
  - `feat(ui): display active RX/TX rates on SLIRP topology nodes`
  - `docs(contracts): document /v1/capture/start bpf validation rules`

---

## 3. 开发环境与提交前必跑检查

前置工具：Windows 10 22H2+ / Win11 (x64)、Rust `stable` (`x86_64-pc-windows-msvc`)、MSVC Build Tools 2022、Node.js 22+、`pnpm` 10+、Python 3.12+。

提交 PR 前请在本地完整跑通相关模块的检查：

```powershell
# 1. Rust 核心与 CLI（建议在 VS x64 Native Tools 命令提示符或加载 vcvars64.bat 后运行）
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 2. Tauri v2 桌面端宿主
cargo check --manifest-path app/src-tauri/Cargo.toml

# 3. 前端 React + TypeScript
pnpm --dir app/ui install --frozen-lockfile
pnpm --dir app/ui test
pnpm --dir app/ui build

# 4. Guest Agent (Python)
python -m pytest -v guest/agent/tests
```

---

## 4. 跨层契约与依赖管理红线

1. **跨层接口同步**：凡修改 Rust DTO（`arch.rs`）、Tauri IPC 命令（`app/src-tauri/src/lib.rs`）、前端 IPC（`app/ui/src/lib/ipc.ts`）、`fw_cfg` 注入结构或 Guest Agent `/v1/*` 协议，**必须**同步更新 [docs/architecture-contracts.md](docs/architecture-contracts.md)。
2. **外部依赖哈希锁定**：严禁向仓库引入未校验来源的二进制。新增或升级外部依赖（QEMU、WebView2、基础镜像等）时，必须同步更新 [dependencies.json](dependencies.json) 或 [images-manifest.json](images-manifest.json)，注明上游 URL、完整 `SHA-256` / `SHA-512` 摘要与许可证。
3. **禁止提交的文件**：
   - 编译产物与运行缓存：`target/`、`runtime/`、`node_modules/`、`app/ui/dist/`、`app/src-tauri/gen/schemas/`
   - 虚拟磁盘、安装包与抓包：`*.qcow2`、`*.exe`、`*.dll`、`*.msix`、`*.zip`、`*.pcap`、`*.pcapng`
   - 任何本机绝对路径、用户名、私钥/证书（`*.pfx`、`*.key`、`secrets.json`、`id_ed25519`）或诊断导出包。

---

## 5. Pull Request 提交流程

1. Fork 本仓库并在新分支完成开发与单测。
2. 参照 [docs/CODE_REVIEW_GUIDELINES.md](docs/CODE_REVIEW_GUIDELINES.md) 完成提交前五维自查。
3. 填写 `.github/PULL_REQUEST_TEMPLATE.md` 中的核对清单（单次 PR 建议控制在 **400 行有效改动以内**，便于高质量审查）。
4. 确保 GitHub Actions CI 全绿并至少获得 1 名维护者批准后，采用 **Squash and Merge** 合入 `main`。
