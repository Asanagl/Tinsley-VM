## 变更摘要 (Summary)
<!-- 简要说明本次 PR 解决的问题或新增的能力 -->

Closes #

## 变更类型 (Type of Change)
- [ ] 🐛 Bug 修复 (`fix`)
- [ ] ✨ 新特性 (`feat`)
- [ ] 📝 文档与规范 (`docs`)
- [ ] ♻️ 重构 (`refactor`)
- [ ] 📦 构建 / 打包 / CI (`build` / `ci` / `chore`)

## 跨层契约与清单核对
- [ ] 未改动跨层接口；或已同步更新 `docs/architecture-contracts.md`
- [ ] 未改动外部二进制依赖；或已更新 `dependencies.json` / `images-manifest.json` 哈希与许可证
- [ ] 已确认不包含二进制文件、`.qcow2`、个人绝对路径、私钥/凭据或派生生成物

## 本地验证结果 (Local Verification)
- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `cargo check --manifest-path app/src-tauri/Cargo.toml`
- [ ] `pnpm --dir app/ui test` & `pnpm --dir app/ui build`
- [ ] `python -m pytest -v guest/agent/tests`

## 安全与审查自查 (`docs/CODE_REVIEW_GUIDELINES.md`)
- [ ] 本地 HTTP/WS 客户端均禁用系统代理（`.no_proxy()`）
- [ ] 非 loopback 端口暴露与重置类破坏性操作已做严格校验与用户二次确认
- [ ] Guest 执行、终端与上传文件均遵循最小权限（`tinsley` 用户，无越权 `root` GUI）
- [ ] 兼容只读安装目录（NSIS / MSIX `WindowsApps`）与便携模式
