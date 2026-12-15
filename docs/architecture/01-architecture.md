# ZenPie 总体架构

## 这篇讲什么

ZenPie 是一个用 Rust 写的插件加载器，负责把不同的 AI 工具接进来。桌面端、本地服务和远程服务器是同一个程序的三种用法，不是三个程序。核心能力由插件提供，宿主只负责加载插件、鉴权、存储和网络。

这篇讲三件事：两个仓库各放什么，本地服务、桌面端和远程服务器是什么关系，安全边界在哪。写给第一次看这个项目的人，也写给改代码前要确认边界的人。槽位的种类和每个槽位能装几个插件，定义在 [`crates/zenpie-host/src/slot.rs`](../../crates/zenpie-host/src/slot.rs)。插件接口的契约见 [03-plugin-abi.md](03-plugin-abi.md)，界面规则见 [02-layout.md](02-layout.md)。

## 两个仓库怎么分工

主仓库放宿主、公开接口和桌面端。插件仓库 [`ZenAppDev/zenpie-plugins`](https://github.com/ZenAppDev/zenpie-plugins) 只依赖主仓库公开的 `zenpie-plugin` 和 `zenpie-decl`，不依赖宿主的内部代码。这样插件可以单独发版，宿主改内部实现也不会直接弄坏插件。

`tests/deps` 是一组检查，在持续集成里核对下面四条边界，违反哪条就报错：

- 核心、宿主和网关三个库（`zenpie-core`、`zenpie-host`、`zenpie-gateway`）不编译任何 C 代码，没有例外。见 [ADR-0021](../adr/0021-Use-CPUI-with-zero-C-guard.md)。
- 桌面端不直接依赖核心、网关和宿主的内部代码，只能通过公开接口和本地服务通信。
- 网关不依赖界面库。关掉界面功能单独构建时，不会带进任何图形框架。
- 核心代码不写死官方插件的名字。官方插件和社区插件走同一套公开接口，宿主不认任何一家的名字。

这些检查的代码在 [`tests/deps/src/`](../../tests/deps/src/) 里，从 [`lib.rs`](../../tests/deps/src/lib.rs) 看起，规则细节以代码为准。

## 槽位：核心组件与扩展插件

插件按槽位分类，槽位分两类。核心槽位只准装一个插件，管路由、MCP 工具目录、技能库和接口格式转换。扩展槽位可以同时装多个插件，比如模型供应商、AI 工具适配、请求处理、用量统计和实用工具。完整的槽位清单定义在 [`crates/zenpie-host/src/slot.rs`](../../crates/zenpie-host/src/slot.rs)。

下面三条边界是这篇的重点，代码和检查只能守住其中一部分，其余要靠人判断：

- 核心槽位没有内置替代。缺 `mcp`、`protocol`、`skills` 插件时，宿主直接报错或提示安装，不会悄悄用一段内置代码顶替；`router` 插件属于可选的高级路由增强（用于多供应商备用线路、故障切换、模型别名与智能选路），不安装时仍可直接按 `供应商/模型` 调用已启用的模型并正常同步本机 AI 工具。原因是路由编排和格式转换一旦有了内置实现，就会和插件各走一套，时间一长必然对不上。
- 扩展插件不进一级侧栏。`provider`、`agent`、`tools`、`middleware`、`observer` 这几类插件的数量不固定。如果每个插件都在侧栏加一项，插件越多侧栏越长。所以它们只能出现在固定页面的配置、动作和状态区域里。这条由哪条测试检查，写在 [02-layout.md](02-layout.md) 里。
- 官方插件和社区插件同权。宿主不写死任何官方插件的名字。官方插件和社区插件用同一套公开接口，安装前都要经过同样的权限确认。原因见 [ADR-0023](../adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md) 和 [ADR-0024](../adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md)。

## 本地服务、桌面端与远程服务器

本地服务是后台进程，负责接 AI 工具的请求。桌面端是窗口界面，让你看配置、改配置。远程服务器是把同一个本地服务跑在另一台机器上。桌面端可以连上远程服务器，替你管理那台服务的模型、密钥、路由和插件。

桌面端启动时会自动拉起本机服务，不用先手动启动服务再开界面。没有显示器的机器只跑服务。连接和转发的规则见 [06-multi-instance-federation.md](06-multi-instance-federation.md)。

```text
本地电脑（zenpie --gui）
  ZenPie 桌面工作台
    ├─ 顶栏切换器：本机 ⇄ 远程服务器
    └─ 本地加载器：把配置写进本机的 AI 编程工具
          │ 本地管理接口                  │ 远程管理接口（HTTPS + 管理密钥）
          ▼                               ▼
本机后台服务（zenpie serve）         远程服务器（Docker 里的 zenpie serve）
  只监听本机回环地址                   监听 0.0.0.0，同一网络里的机器都能连
```

本机服务默认只监听本机回环地址，别的机器连不进来。容器要让外部连进来，所以监听 `0.0.0.0`，见 [`Dockerfile`](../../Dockerfile)。端口和监听地址的默认值定义在 [`crates/zenpie-api/src/lib.rs`](../../crates/zenpie-api/src/lib.rs) 和 [`crates/zenpie/src/cli.rs`](../../crates/zenpie/src/cli.rs)。

命令行有哪些子命令，看 [`crates/zenpie/src/cli.rs`](../../crates/zenpie/src/cli.rs) 的 `enum Command`。其中 `zenpie key` 这组命令在本机服务没运行时，会直接读写配置文件，见 [`crates/zenpie/src/cli/keys.rs`](../../crates/zenpie/src/cli/keys.rs)。桌面端和本机服务之间通过一个本地套接字通信，路径规则定义在 [`crates/zenpie-gateway/src/gateway.rs`](../../crates/zenpie-gateway/src/gateway.rs)。

## 安全边界

服务有两个对外接口，鉴权方式不同。AI 接口给本机的 AI 工具调用模型和 MCP 工具，用 AI 调用密钥鉴权，密钥按哈希核对。管理接口管密钥、路由和插件配置，用管理密钥鉴权。管理接口的鉴权头是 `X-Zenpie-Admin-Key`，定义在 [`crates/zenpie-api/src/lib.rs`](../../crates/zenpie-api/src/lib.rs) 的 `ADMIN_HEADER`。

密钥不存进操作系统的钥匙串。所有密钥以权限受限的文件存在本机数据目录下，文件清单和格式见 [ADR-0022](../adr/0022-Store-all-secrets-as-0600-files-under-zenpie-dat.md)。已保存的上游服务密钥还会再加密一层。主密钥或密文损坏时，服务直接拒绝启动，不会带着坏密钥继续跑。

写 AI 工具的配置文件之前，宿主必须先备份原文件，再生成一份结构化的修改计划。用户看完修改前后的对照并确认之后，宿主才会落盘。这样你能看见改了什么，也能一键还原。官方的 AI 工具适配插件在插件仓库的 `agents/` 目录下。它们只负责找到本机 AI 工具的配置位置并生成修改计划，真正写文件的是宿主。

## 名字约定

下面几项是读代码时必须认得的名字，每项都标了定义它的源文件。

- 可执行文件叫 `zenpie`。在终端里它是命令行工具，加 `--gui` 启动桌面端，见 [`crates/zenpie/src/cli.rs`](../../crates/zenpie/src/cli.rs)。
- 插件包的后缀是 `.zenpie-plugin`，见 [`crates/zenpie-host/src/package.rs`](../../crates/zenpie-host/src/package.rs)。
- 环境变量统一用 `ZENPIE_` 前缀。各变量定义在读取它的代码里，例如主密钥变量在 [`crates/zenpie-core/src/crypto.rs`](../../crates/zenpie-core/src/crypto.rs)，数据目录变量在 [`crates/zenpie-x/src/dirs.rs`](../../crates/zenpie-x/src/dirs.rs)。
- 管理接口的鉴权头是 `X-Zenpie-Admin-Key`，见 [`crates/zenpie-api/src/lib.rs`](../../crates/zenpie-api/src/lib.rs)。
- macOS 应用的标识和容器镜像名分别定义在 [`scripts/release/make_dmg.sh`](../../scripts/release/make_dmg.sh) 和 [`Dockerfile`](../../Dockerfile) 里。
