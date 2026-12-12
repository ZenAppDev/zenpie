---
supersedes: [ADR-0005]
aliases: [ADR-0005]
sources: [crates/zenpie-desktop/src/federation.rs, crates/zenpie-desktop/src/agent_sync/keys.rs, crates/zenpie-gateway/src/gateway/sync.rs, docs/architecture/13-cross-device-sync.md]
recheck-when: hardware-backed non-exportable credential storage or enterprise policy requires OS keyring
created: 2026-12-12
---

# Store all secrets as 0600 files under .zenpie/data without OS keyring

本决策取代原 ADR-0005。

## 背景

原 ADR-0005 要求桌面端通过 `keyring` 4.x 把远程服务器管理密钥与本地 AI 工具密钥写入系统钥匙串。系统还须额外维护 `desktop-nodes.keys.json` 加密备份，用于跨设备同步中转。

实际跨平台使用与多设备同步中，系统钥匙串带来三个问题：
1. 密钥脱离 `~/.zenpie/` 目录，备份、迁移或直接比对本机配置时必须额外维护双写备份文件（`desktop-nodes.keys.json`）与回退标记（`admin_key_storage`）。
2. 无头服务器、WSL、精简 Linux 桌面与跨平台自动化测试反复触发钥匙串不可用或系统授权弹窗，增加排障成本。
3. 引入 `keyring`、`keyring-core` 及三平台原生 store 依赖树（Linux 侧还拖入 `zbus-secret-service-keyring-store` / `secret-service`）。

## 结论

1. **全量移除 OS 钥匙串与 `keyring` 依赖**：从工作区 `Cargo.toml`、`crates/zenpie-desktop/Cargo.toml` 与 `Cargo.lock` 彻底移除 `keyring` 及其平台后端；移除 `SecretBackend` / `SystemKeyring` / `AgentKeyring` / `FileOnly` / `desktop-nodes.keys.json` 与 `spawn_zed_credential_sync`，不保留旧版钥匙串回退或迁移垫片。
2. **所有密钥统一以 `0600` 普通文件存于 `.zenpie/data/`**：
   - 远程服务器清单与管理密钥直接存于 `<data-dir>/desktop-nodes.json`（`0600`，由 [`crates/zenpie-desktop/src/federation.rs`](../../crates/zenpie-desktop/src/federation.rs) 的 `DesktopNodeStore` 原子写入），仍与 `gateway.json` 物理隔离。
   - 本地 AI 工具专用调用密钥直接存于 `<data-dir>/desktop-agent-keys.json`（`0600`，由 [`crates/zenpie-desktop/src/agent_sync/keys.rs`](../../crates/zenpie-desktop/src/agent_sync/keys.rs) 的 `AgentKeyStore` 原子写入）。
   - 网关主密钥、多设备同步密钥与可选 HTTPS Git 同步令牌分别存于 `<data-dir>/master.key`、`<data-dir>/sync.key` 与 `<data-dir>/sync-git.token`（均为 `0600` 文件；环境变量 `ZENPIE_MASTER_KEY` / `ZENPIE_SYNC_KEY` / `ZENPIE_SYNC_GIT_TOKEN` 优先）。
3. **私有 Git 仓库跨设备同步直读直写 `.zenpie/data/`**：同步仓库必须设为私有仓库；开启 `sync_secrets` 时，`gateway/sync` 从 `gateway.json` 与 `desktop-nodes.json` 导出密钥并以 `SyncKey`（存于 `data/sync.key`）封装进 `secrets/secrets.enc.json`（`enc:sync:v1:`），导入端直接还原至本机 `gateway.json` 与 `desktop-nodes.json`（`0600`）。`data/master.key`、`data/sync.key`、`data/sync-git.token`、`data/desktop-nodes.json` 与 `data/desktop-agent-keys.json` 均由 [`crates/zenpie-x/src/sync/paths.rs`](../../crates/zenpie-x/src/sync/paths.rs) 硬排除，禁止作为未封装原文件推送到仓库根目录。

## 否决的方案

- **继续保留 `keyring` 并在失败时降级到 `0600` 文件（原 ADR-0005）**：维持系统钥匙串、`desktop-nodes.json` 与 `desktop-nodes.keys.json` 三路状态同步，复杂度高且跨设备同步与无头环境体验不一致。
- **保留旧版钥匙串只读迁移垫片**：仍须在 `Cargo.toml` 保留 `keyring` 与三平台原生 store 依赖树，无法达成彻底移除钥匙串依赖的目标。

## 重查条件

当明确需要硬件不可导出凭据保护（如 Secure Enclave / TPM 绑定密钥）或企业合规策略强制要求接入平台系统钥匙串时，重新评估。

## 附录

验证命令：

```bash
cargo test -p zenpie-deps-guard
cargo test -p zenpie-x sync
cargo test -p zenpie-desktop --lib -- federation:: agent_sync:: ui::settings::
```
