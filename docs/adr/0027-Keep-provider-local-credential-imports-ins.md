---
sources: [crates/zenpie-decl/src/auth.rs, crates/zenpie-host/src/manifest.rs, crates/zenpie-host/src/gate.rs, crates/zenpie-gateway/src/gateway/admin/keys.rs, crates/zenpie-desktop/src/local_import.rs, crates/zenpie-desktop/src/ui/models/login_sheet.rs]
recheck-when: "Provider authorization moves to a new ABI, or local credential import needs write access"
created: 2026-12-14
---

# Keep provider local credential imports inside confirmed manifest capabilities

## 背景

Provider 插件需要导入用户已登录客户端的凭据，但 `gateway-base` 不提供本地文件、SQLite 或随机数接口。若让桌面端直接执行插件运行时返回的任意路径，权限就绕过了安装和更新时的清单 Diff；若在 Wasm 内用固定种子生成 PKCE 参数，`state` 与 `code_verifier` 也不具备不可预测性。

## 结论

**复用 ABI 1.0 的 `provider#authorize/finish`，在 `zenpie-decl` 增加授权扩展类型；文件读取和 PKCE 熵由宿主掌握，插件不能自行扩权。**

1. 清单新增 `[capabilities].local_import_paths`，仅 provider 可用。它是精确虚拟路径列表，支持伴随文件所需的 `{field}` 占位符，不支持 glob、`..` 或裸绝对路径。
2. 网关在 `authorize` 响应中从当前已确认清单注入 `allowed_paths`。桌面端只接受同时位于运行时 descriptor 与该清单列表内的路径。任一候选不存在或校验失败只跳过该候选，不影响手动粘贴入口。
3. 桌面端展示真实路径，用户点击确认后才在后台读取。JSON 来源必须解析为对象；SQLite 来源只读取声明表和键。伴随文件必须匹配清单占位路径、与主文件同目录，并再次检查规范化路径。
4. 文件解析位于独立 `local_import` 模块，不属于 UI 模型。SQLite 只读实现保持零 C 依赖，支持 WAL 与溢出页；读取前后核对主库、WAL、rollback journal 元数据和 change counter，变化时重读，持续变化则失败。
5. PKCE 的 `state` 和 `code_verifier` 由网关 CSPRNG 生成。插件只声明授权 URL 和 loopback origin；桌面端在回调后把 verifier 随 `finish` 输入交给插件。回调缺失或不匹配 `state` 必须拒绝。
6. 企业 External IdP 的域名不写入插件静态清单。桌面端从待导入凭据提取 HTTPS token endpoint，向用户展示准确域名；再次确认后才加入既有 `granted_hosts`，随后允许插件刷新。运行时网络层继续执行危险地址拦截。
7. 宿主在 `zenpie-host` 的统一 provider 调用入口向每个参数对象注入 `now-unix-secs`，覆盖推理、模型、额度、authorize、finish 和 refresh，调用方不得各自伪造时钟。Wasm ABI 保持不变；该字段只用于过期判断，插件仍须容忍旧宿主缺少字段。

## 否决的方案

- **运行时 descriptor 自行声明可读范围**：绕过 ADR-0013 的清单权限 Diff，不能作为安全边界。
- **给 provider 注入 `host-local-probe`**：会把 `local-base` 能力扩大到网关插件，且仍不能解决 SQLite 与随机数问题。
- **Wasm 固定种子计数器生成 PKCE 参数**：不同全新安装可产生相同 state 与 verifier，不满足防 CSRF 和授权码保护要求。
- **导入后回写来源客户端**：会扩大为写权限并引入两个客户端并发轮换刷新令牌的冲突；本方案只复制凭据；UI 必须说明来源客户端的重登行为取决于 Kiro 的刷新令牌轮换策略。

## 重查条件

当 provider 获得新的 ABI 随机数或受控本地凭据接口，或确需与来源客户端共享并回写刷新令牌时，重新评估此方案。
