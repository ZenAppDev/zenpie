# 远程服务器

## 这篇讲什么

除了本机桌面端，你还会在家庭 NAS、公司内网的 GPU 机或云主机上用 Docker 跑 `zenpie serve`。桌面端可以把这样一台服务器当成自己直接管理的机器：改配置、看密钥健康、看插件和日志。这篇讲连接怎么建立、请求怎么转发、哪里会挡下来。

## 设计边界

- 粘贴配对链接就能直接管理那台服务器，不是只看到一个地址的黑盒。
- 请求只转发一次，远程服务器不会再转给第三台。
- 每台服务器只对外提供自己直接托管的模型和工具，不从别的服务器借。
- AI 工具适配与本机全局规则仅在用户本机桌面端运行，远程服务器绝不触碰本机 AI 工具配置文件；远程 MCPs（仅限 HTTP / SSE，拦截本机 `stdio`）与远程技能库（桌面端完成检索审计后直连远端 `/api/v1/skills/*` 读写与 `SKILL.md` 预览）支持在远程工作区直接管理。
- 私网穿透交给 Tailscale、WireGuard、SSH 隧道这类底层网络。ZenPie 不做中继，也不内置 SaaS 账号。

## 首启配对与两种密钥

- 首次启动时，如果没有主密钥文件也没设 `ZENPIE_MASTER_KEY`，`zenpie serve` 自动生成主密钥，签发一把管理密钥和一把 AI 调用密钥，并在日志里打印一次配对链接。链接的拼法见 [`crates/zenpie/src/cli/keys.rs`](../../crates/zenpie/src/cli/keys.rs) 的 `build_pairing_uri`；之后可以用 `zenpie key list|add|pair|remove|rotate` 管理这些密钥。
- AI 调用密钥只能调推理接口（`/v1/*` 与 `/mcp`），可以绑定模型和工具白名单，调不到管理接口。
- 管理密钥只存在桌面端，写成 `.zenpie/data/desktop-nodes.json`，见 [ADR-0022](../adr/0022-Store-all-secrets-as-0600-files-under-zenpie-dat.md)。任何 `zenpie serve` 网关都不保存别的服务器的管理密钥，所以一台失守不会波及别的服务器。

## 转发规则与防环

- 目录接口 `/v1/federation/catalog` 只返回这台服务器自己托管的模型与 MCP 工具，不带别的服务器的条目。
- 每台服务器首次启动生成不可变的 `instance_id`，存在 `<data-dir>/instance.json`。把自己加成远程服务器会被直接拒绝。
- 转发的请求带下面这几个头，判断逻辑见 [`crates/zenpie-gateway/src/gateway/inference/auth.rs`](../../crates/zenpie-gateway/src/gateway/inference/auth.rs) 的 `check_federation_headers_for`：

| 请求头 | 作用 |
| --- | --- |
| `X-Zenpie-Via` | 转发链上经过的 `instance_id` 列表。对端发现自己在列表里，就返回 508，说明请求绕成了环 |
| `X-Zenpie-Hops-Remaining` | 固定为 0。对端如果还要再转给第三台，就返回 508 |
| `X-Zenpie-Request-Id` | 串联一次请求经过的每台服务器，桌面端靠它拼出整条链路 |
| `X-Zenpie-Deadline-Ms` | 这次请求还剩多少超时时间 |
| `X-Zenpie-Agent` | 调用密钥没绑定 AI 工具时，用它当这次调用的调用方身份 |
| `X-Zenpie-Exhausted` | 对端告诉入口：这台服务器已无可用密钥，不要再重试 |

## 网络范围

- 分本机、内网、远端三档，界面上就用这三个词，见 [`crates/zenpie-api/src/lib.rs`](../../crates/zenpie-api/src/lib.rs) 的 `NetworkZone::label`。
- 路线按候选顺序故障转移，可直接切换到配置好的远程服务器模型；如果需要按网络范围限制调用方，为调用密钥配置访问范围白名单。
- 给调用密钥绑定访问范围规则后，密钥的有效范围是“密钥白名单 ∩ 规则”。
- 节点地址同时允许 `https://` 与 `http://`（覆盖本机回环、内网与远端自托管节点），继续拒绝非法格式、内联凭据、`#fragment` 以及云元数据、链路本地、多播与 `0.0.0.0` 等不可路由目标，校验逻辑见 [`crates/zenpie-core/src/config.rs`](../../crates/zenpie-core/src/config.rs) 的 `validate_peer_url`。
- 每台服务器可以单独设代理和额外根证书，字段见 [`crates/zenpie-core/src/config.rs`](../../crates/zenpie-core/src/config.rs) 的 `PeerRecord`。
- 没有启用的远程服务器时后台探活挂起等待事件通知（零空转），配置了启用的远程服务器后才按固定间隔探活，见 [`crates/zenpie-gateway/src/gateway/federation.rs`](../../crates/zenpie-gateway/src/gateway/federation.rs) 的 `peer_probe_loop`。

## 远程 MCP 工具

- 工具名固定是 `<对端服务id>__<tool>`，见插件仓 `core/mcp-hub` 的源码头注释。
- 远程服务器在 `/v1/federation/catalog` 中按服务维度返回可用 MCP 列表（`mcp_services`）。本地实例把这些可用服务拉平展示为独立条目（`peer:<peer_id>/<service_id>`），不按服务器整行显示；默认不分配给任何 AI 工具，用户在「MCPs」页勾选后才对 AI 可见。
- 在远程服务器工作区管理 MCP 时，只保留服务名称与接口地址及启用开关，不展示 AI 工具分配列和加载方式列。
- 一台服务器离线只隔离它贡献的工具，本机和其他服务器的工具照常可用。
