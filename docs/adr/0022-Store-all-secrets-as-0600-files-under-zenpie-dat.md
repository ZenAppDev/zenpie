---
supersedes: [ADR-0005]
aliases: [ADR-0005]
sources: [crates/zenpie-desktop/src/federation.rs, crates/zenpie-desktop/src/agent_sync/keys.rs, crates/zenpie-agent/src/sync/keychain.rs, crates/zenpie-gateway/src/gateway/sync.rs, docs/architecture/11-cross-device-sync.md]
recheck-when: hardware-backed non-exportable credential storage or enterprise policy requires OS keyring
created: 2026-12-12
---

# Store all secrets as 0600 files under .zenpie/data without OS keyring

本决策取代原 ADR-0005。

## 背景

原 ADR-0005 要求桌面端通过 `keyring` 4.x 把远程服务器管理密钥和本地 AI 工具密钥写进系统钥匙串。系统还要额外维护一份 `desktop-nodes.keys.json` 加密备份，用于跨设备同步中转。

实际跨平台使用和多设备同步中，系统钥匙串带来三个问题：

1. 密钥脱离 `~/.zenpie/` 目录，备份、迁移或直接比对本机配置时，必须额外维护双写备份文件（`desktop-nodes.keys.json`）和回退标记（`admin_key_storage`）。
2. 无头服务器、WSL、精简的 Linux 桌面和跨平台自动化测试会反复遇到钥匙串不可用或系统授权弹窗，排障成本高。
3. 要引入 `keyring`、`keyring-core` 和三个平台各自的原生 store 依赖树（Linux 侧还拖进 `zbus-secret-service-keyring-store` / `secret-service`）。

## 结论

1. **彻底去掉系统钥匙串和 `keyring` 依赖**：从工作区 `Cargo.toml`、`crates/zenpie-desktop/Cargo.toml` 和 `Cargo.lock` 里删掉 `keyring` 及其平台后端。同时删掉 `SecretBackend` / `SystemKeyring` / `AgentKeyring` / `FileOnly` / `desktop-nodes.keys.json` 和 `spawn_zed_credential_sync`，不保留旧钥匙串的回退或迁移垫片。
2. **所有密钥都存成 `.zenpie/data/` 下的 `0600` 普通文件**：
   - 远程服务器清单和管理密钥存在 `<data-dir>/desktop-nodes.json`（`0600`，由 [`crates/zenpie-desktop/src/federation.rs`](../../crates/zenpie-desktop/src/federation.rs) 的 `DesktopNodeStore` 原子写入），仍与 `gateway.json` 物理分开。
   - 本地 AI 工具的专用调用密钥存在 `<data-dir>/desktop-agent-keys.json`（`0600`，由 [`crates/zenpie-desktop/src/agent_sync/keys.rs`](../../crates/zenpie-desktop/src/agent_sync/keys.rs) 的 `AgentKeyStore` 原子写入）。当第三方工具本身从 macOS 钥匙串读取外部 API Key 时，手动同步才会调用系统 `security` 命令写入限定于网关地址的条目（[`crates/zenpie-agent/src/sync/keychain.rs`](../../crates/zenpie-agent/src/sync/keychain.rs)）。该路径不引入 `keyring` 依赖，也不改变 ZenPie 自身凭据的 `0600` 文件存储。
   - 桌面端管理 Key 存在 `<data-dir>/desktop-admin.key`（`0600`，见 [`crates/zenpie-desktop/src/daemonctl.rs`](../../crates/zenpie-desktop/src/daemonctl.rs) 的 `ADMIN_KEY_FILE`）。
   - 网关主密钥、多设备同步密钥和可选的 HTTPS Git 同步令牌分别存在 `<data-dir>/master.key`、`<data-dir>/sync.key` 和 `<data-dir>/sync-git.token`（都是 `0600` 文件；同名环境变量 `ZENPIE_MASTER_KEY` / `ZENPIE_SYNC_KEY` / `ZENPIE_SYNC_GIT_TOKEN` 优先）。
3. **跨设备同步直接读写 `.zenpie/data/` 下的文件**：同步仓库必须设为私有。打开 `sync_secrets` 后，`gateway/sync` 从 `gateway.json` 和 `desktop-nodes.json` 导出密钥，用 `SyncKey`（存在 `data/sync.key`）封装进 `secrets/secrets.enc.json`（前缀 `enc:sync:v1:`），导入端直接还原到本机的 `gateway.json` 和 `desktop-nodes.json`（`0600`）。`data/master.key`、`data/sync.key`、`data/sync-git.token`、`data/desktop-nodes.json` 和 `data/desktop-agent-keys.json` 都被 [`crates/zenpie-x/src/sync/paths.rs`](../../crates/zenpie-x/src/sync/paths.rs) 硬排除，不允许作为未封装的原文件推到仓库根目录。

## 否决的方案

- **继续用 `keyring`，失败时退回 `0600` 文件（原 ADR-0005）**：系统钥匙串、`desktop-nodes.json` 和 `desktop-nodes.keys.json` 三处状态要同步，复杂度高，跨设备同步和无头环境的体验也不一致。
- **保留旧钥匙串的只读迁移垫片**：`Cargo.toml` 里还得留着 `keyring` 和三个平台的原生 store 依赖树，达不到彻底去掉钥匙串依赖的目的。

## 重查条件

当明确需要硬件不可导出凭据保护（例如 Secure Enclave / TPM 绑定密钥），或企业合规策略强制要求接入平台系统钥匙串时，重新评估。

## 附录

验证命令：

```bash
cargo test -p zenpie-deps-guard
cargo test -p zenpie-x sync
cargo test -p zenpie-desktop --lib -- federation:: agent_sync:: ui::settings::
```
