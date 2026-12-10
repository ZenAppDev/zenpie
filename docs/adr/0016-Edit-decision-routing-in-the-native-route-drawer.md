---
sources: [docs/specs/decision-routing-scope.md, crates/desktop/src/ui/key_sheet.rs, crates/desktop/src/ui/plugins.rs, crates/zenpie-core/src/router.rs, crates/zenpied/src/gateway/admin.rs]
recheck-when: "zenpie-decl adds object-list fields, or a second router plugin ships its own decision config"
created: 2026-12-10
---

# Edit decision routing in the native route drawer

## 背景

`router-core` 的动态决策、会话亲和和候选决策属性（路由组的 `decision`，候选的 `id`、`description`、`supports_images`）只能在插件抽屉的「高级 JSON 配置」里改。#36 把「不单做定制界面」列为非目标。[02-layout.md](../architecture/02-layout.md) §2.2 要求路由等日常配置在原生表单与抽屉中完成闭环，这条非目标与它冲突，也回到了 [ADR-0014](0014-Ship-built-in-core-hubs-with-zenpie-decl-1-1-and.md) 否决的「绕道通用 JSON 存取」。

JSON 入口还有两个实际问题：

1. 读取设置失败后仍能保存，提交的 `{}` 会清空整张路由表、别名和默认路由。
2. 决策后端的主机名要另外填进「额外允许访问的域名」。漏填时每次决策都以 `host_not_granted` 回落，界面上看不出原因。

## 结论

1. 在「路由与限制」的路线抽屉（`crates/desktop/src/ui/key_sheet.rs` 的 `open_router_route_sheet`）里加「动态决策」分组和候选的决策属性。字段、默认值和校验见 [decision-routing-scope.md](../specs/decision-routing-scope.md) §3.6。
2. 字段名和取值范围由桌面端掌握。网关仍把 `decision` 当作不透明的 JSON 保存，只读取 `enabled` 和 `base_url` 两个键来写授权主机。
3. 宿主的 `RouteCandidateConfig` 和 `RouterCandidateDto` 增加 `supports_images`，「路由与限制」页保存时不再丢掉这个键。
4. `PUT /api/v1/router` 在同一次配置写入里，把开启决策的路由组的决策后端主机名并入 `granted_hosts["router-core"]`，只增不删。
5. 表单上线后，插件抽屉里 `router-core` 的 JSON 改为只读。

## 否决的方案

- **保留插件抽屉里的 JSON 编辑**：违背 02-layout §2.2；读取失败后的空保存会清空路由表；用户还要知道模块名 `default` 和授权主机。
- **扩展 `zenpie-decl`，让 `router-core` 自己声明逐组表单**：`zenpie-decl` 1.1 的 `FieldKind` 只有扁平字段，没有对象列表。加对象列表要改公共契约，目前只有 `router-core` 用得上。
- **在插件抽屉里给 `router-core` 单做一个表单**：同一张路由表会有两个编辑入口。路线抽屉已经能编辑路由组和候选。
- **桌面端保存路由后再调用 `PUT /api/v1/plugins/router-core/granted-hosts`**：路由和授权分成两次写入，第二次失败会留下没有授权的决策组。远端节点和其他管理客户端也要各自实现一遍。
- **网关按决策配置重算整个授权列表，删掉不再引用的主机**：会删掉用户手动加的主机。MCP 服务管理写授权主机时也只增不删。
