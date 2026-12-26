# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :---: |
| `0.1.x` | Yes |

---

## Reporting a Vulnerability (私密安全漏洞上报)

**请勿在公开 GitHub Issue、Discussion 或 PR 中披露未修复的安全漏洞。**

凡涉及以下风险的安全问题，请统一通过 GitHub **Private Vulnerability Reporting**（仓库页面 `Security` → `Advisories` → `Report a vulnerability`）私密提交：

- Windows 宿主机权限提升、DLL 搜索路径劫持或任意命令执行（如 `cmd.exe` / PowerShell / QEMU 参数注入）；
- QMP / HMP 选项注入或 `0.0.0.0` 局域网暴露防护绕过；
- `tinsley-agent` Bearer Token 鉴权绕过、代理泄漏（`127.0.0.1` 未绕过系统代理）或 `/v1/files*` 路径/符号链接穿越；
- Guest Agent 内命令/参数注入（如 `tcpdump` 参数注入、非预期的 `root` 图形界面/进程提权）；
- 镜像/运行时下载器的 SHA-256 校验绕过；
- 诊断包导出（`events.rs`）未脱敏 Token、私钥或凭据。

### 响应时间目标（SLA）
- **初步确认**：收到报告后 **72 小时内** 确认复现范围与严重度；
- **修复发布**：高危问题（P0）优先制备修复补丁，在协调披露周期内发布安全更新并致谢（如需）。

---

## 诊断日志与 Issue 脱敏提示

提交常规 Bug Issue 时，请务必使用软件内置的“导出诊断包”功能（会自动剔除 `secrets.json`、`id_ed25519`、`fw_cfg.json` 并脱敏 `agent_token`）。**切勿**手工复制粘贴包含 Token、SSH 私钥或个人文件路径的原始文件内容到公开 Issue 中。
