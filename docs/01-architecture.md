# zenpie 架构：桌面端 + Daemon（Rust）

> 状态：草案 v0（2026-12-07）。本文只记当前结论，标了「待决策」的地方需要确认。
> 参考：birdie 的 [architecture.md](../../../jorben/birdie/docs/architecture.md)（Go + MyGo）。**产品层面的决策**（实例、鉴权、Agent 接入、订阅授权）默认沿用 birdie，表中标【沿用】，只写结论和 Rust 下的差别；**Rust 技术方案**和**插件对桌面端的影响**是本文的重点，标【新】。
> 选型依据：Rust 能否胜任、gpui 与 cpui 的比较，见前期评估（已确认：Rust + gpui/gpui-kit + Caddy 式插件构建）。

## 0. 已确定的决策

**架构与边界**

| # | 决策 | 来源 |
| --- | --- | --- |
| D1 | 架构是**桌面端 + Daemon**。桌面端可以连本地 Daemon，也可以同时连多个远端实例 | 沿用 |
| D2 | **Daemon 只负责网关核心**；本地 Agent 的管理归桌面端，Daemon 不碰任何 Agent | 沿用 |
| D3 | 本地 Daemon 和远端实例是**同一套代码、同一个二进制**，差别只在启动配置 | 沿用 |
| D4 | Daemon **不提供 Web UI**，唯一的界面是桌面端 | 沿用 |
| D5 | **全部用 Rust**：Daemon、桌面端、构建工具、插件接口在同一个 Cargo workspace 里；`rust-toolchain.toml` 固定一个 stable 版本，CI、Docker 构建镜像和 `zenpie-build` 都用它 | 新 |
| D6 | 桌面端用 **gpui**（Zed 的 GPU 渲染 UI 框架）+ **gpui-kit**（longbridge 的组件库，它锁定配套的 gpui 版本）。页面只调用 zenpie 自己的 `desktop::ui` 封装层，不直接调用组件库 | 新 |
| D7 | **不做独立的客户端 CLI**；`zenpied` 只保留几个运维子命令（§2.3） | 沿用 |

**插件（Caddy 式构建）**

| # | 决策 | 来源 |
| --- | --- | --- |
| D8 | 插件采用 **Caddy 式构建**：插件是独立仓库里的独立 crate，用 `zenpie-build` 生成一个临时 Cargo 工程，把插件**静态编进** `zenpied`。不做动态库插件（Rust 没有稳定 ABI），不做独立进程插件（§3） | 新 |
| D9 | **插件接口是独立发版的 crate `zenpie-plugin`**，只依赖少数长期稳定的公共 crate（§3.2 的白名单），公开接口里不出现 tokio、hyper、reqwest 的类型。v0 不承诺兼容，用真实插件验证后发 v1 | 新 |
| D10 | **注册是显式的**：插件 crate 导出一个注册函数，由 `zenpie-build` 生成的 `main.rs` 逐个调用。不用 `inventory` / `linkme` 这类链接期自动注册 | 新 |
| D11 | **插件 id 绑定 crate**：注册函数在宿主给出的“crate 作用域”里执行，作用域（crate 名、版本、来源、校验和）来自 `zenpie-build` 根据 `Cargo.lock` 生成的构建清单，不是插件自报的；两个 crate 注册同一个 id 时启动失败 | 新（对应 birdie D24） |
| D12 | **插件分种类，id 带命名空间**（参照 Caddy 的模块 id）：`upstream.<name>`（订阅上游，首批唯一开放的种类），预留 `middleware.*`、`router.*`、`observer.*`。一个 crate 可以注册多个模块 | 新 |
| D13 | **所有插件都按社区插件对待**，每个都有安全提示；要求确认的只有**构建**和**启用（按 crate 确认）**两处，确认前不调用它的工厂函数 | 沿用（birdie D25、D26） |
| D14 | **调用插件的每个入口都隔离 panic**（`catch_unwind`），所以带插件的构建**必须** `panic = "unwind"`；Daemon 启动时检查，不满足就不加载插件 | 新 |
| D15 | **连续崩溃保护**：进程级崩溃（abort、栈溢出、OOM）隔离不了；Daemon 连续几次启动后很快崩溃时，下一次以**安全模式**启动，所有插件不加载，桌面端显示原因（§3.6） | 新 |

**插件与桌面端**

| # | 决策 | 来源 |
| --- | --- | --- |
| D16 | **插件永远不改桌面端代码**：插件的界面需求全部以数据声明，桌面端用通用渲染器在固定的**插槽**里显示。官方桌面端适用于任何插件组合 | 沿用并扩展（birdie D27） |
| D17 | **声明类型放在独立 crate `zenpie-decl`**（纯数据，只依赖 serde）。桌面端只依赖 `zenpie-api` 和 `zenpie-decl`，**不依赖 `zenpie-plugin`**，更不依赖任何插件；用依赖测试守住 | 新 |
| D18 | 声明除了 birdie 已有的（信息、授权方式、设置项、额度、进度、错误），再加两类：**动作**（按钮，经 Daemon 回到插件执行）和**受限视图**（固定节点集合的视图树，不能执行代码）（§4） | 新 |
| D19 | **两道校验**：Daemon 加载插件时校验声明，不合法则插件状态为 `error`；桌面端渲染前再校验一遍，因为远端实例可能是别人构建的 | 新 |
| D20 | **逐节点降级**：声明有独立的版本号 `declVersion`；桌面端遇到不认识的节点、授权方式或设置类型，只把这一处替换成“需要更新桌面端”，其余照常显示；保存设置时**不丢弃不认识的值** | 新 |
| D21 | **插件界面有边界**：插件的内容只出现在带“社区插件 · <插件名>”标识的框里，不能画到框外，也不能模仿系统级对话框（插件确认、构建确认、管理 header 输入）；这些系统界面从不由声明生成 | 新 |
| D22 | 授权只有 `paste` 和可选的 `device` 两种通用流程；**桌面端不监听任何本机回调端口**，只打开 `https://` 地址，打开前显示域名 | 沿用（birdie D35） |

**实例、网络与认证**【沿用 birdie D7–D18、D34、D36】

| # | 决策 |
| --- | --- |
| D23 | 桌面端同时管理本地实例和多个远端实例；实例是单用户多设备；每个 Agent 先选目标实例再选模型，不合并多个实例的模型，不做经本地 Daemon 转发 |
| D24 | Daemon 只说明文 HTTP，不做 TLS；推理面和管理面**分开端口**，默认只监听 `127.0.0.1`（官方 Docker 镜像例外）；两个端口都有免认证的 `GET /healthz` |
| D25 | 管理面用 **HTTP header 键值**认证，多组（每台设备一组），只存哈希；推理面用 **API Key**，归属签发它的那组管理 header |
| D26 | **Daemon 是数据目录唯一的写入者**；运维子命令只经本机控制 socket（Unix socket 0600 / Windows named pipe，只允许当前用户）请 Daemon 执行 |

**构建、发布与升级**

| # | 决策 | 来源 |
| --- | --- | --- |
| D27 | **官方只发布纯净版**：官方 `zenpied`、桌面端安装包里带的 `zenpied`、Docker 镜像都不含插件 | 沿用 |
| D28 | 自定义构建有四种方式：Docker → 镜像、Docker → 二进制（`cargo-zigbuild` 交叉编译）、本机 Rust 工具链、**GitHub Actions 模板仓库**（三个平台用原生 runner 构建，解决 macOS 交叉编译和用户机器不装工具链的问题）（§3.5） | 新 |
| D29 | Daemon 核心和插件**尽量不依赖 C 工具链和系统库**：TLS 用 rustls，根证书用 `webpki-roots` 加可配置的额外 CA，不链接 OpenSSL 和系统证书库；不可避免要 C 编译器的 crate（如 ring 的汇编）由构建镜像里的 zig 提供 | 新 |
| D30 | 本地 Daemon 升级不做监听 socket 交接，等没有进行中的请求再重启；新版本起不来就回滚 | 沿用 |

## 1. 与 birdie 的区别

| | birdie（Go） | zenpie（Rust） |
| --- | --- | --- |
| 桌面端 UI | MyGo 原生 UI + Onevra | gpui + gpui-kit |
| 契约 | `pkg/api` 的 Go 类型 | `zenpie-api` crate 的 serde 类型 |
| 插件注册 | `init()` 里 `Register` + 匿名 import | 插件导出注册函数，生成的 `main.rs` 显式调用 |
| 插件 id 绑定模块 | `runtime.Caller` + `debug.ReadBuildInfo` | 宿主给注册函数一个 crate 作用域；构建清单由 `zenpie-build` 从 `Cargo.lock` 生成并编进二进制 |
| 插件接口能依赖什么 | 只有 Go 标准库（标准库里有 `net/http`、`slog`） | 标准库没有 HTTP，所以白名单是 `http`、`bytes`、`futures-core`、`serde`、`serde_json`、`tracing`；HTTP 客户端由宿主经 trait 提供 |
| 构建前检查 | `go list -deps`、`go mod graph` | `cargo metadata`（完整的包依赖图和解析结果） |
| 插件种类 | 只有订阅上游 | 命名空间化的模块 id，首批开放 `upstream`，其余预留 |
| 插件出错隔离 | `recover` | `catch_unwind`，要求 `panic = "unwind"`；另加连续崩溃后的安全模式 |
| 取消语义 | context 取消 | **future 被 drop 就是取消**：不能随请求取消的操作（刷新、Finish）一律 `spawn` 成独立任务 |
| 插件界面 | 信息、授权、设置、额度、进度、错误 | 另加动作和受限视图、插槽和防伪造边框、逐节点降级、按实例缓存 |
| 交叉编译 | `CGO_ENABLED=0` 即可 | `cargo-zigbuild`；macOS 目标有限制，另提供 GitHub Actions 原生构建 |
| 用户自己构建的代价 | 几十秒，Go 工具链约 200 MB | 冷编译要几分钟，工具链以 GB 计；靠 Docker 缓存、持久的 `target` 目录和 CI 模板缓解 |

## 2. 组件

```
┌──────────────────────── 用户电脑 ─────────────────────────────┐
│                                                              │
│  ┌──────────────── ZenPie Desktop（gpui）─────────────────┐   │
│  │ 页面（gpui-kit，经 desktop::ui 封装）                     │   │
│  │ 插件界面渲染器 desktop::decl ← 只认 zenpie-decl 的数据     │   │
│  │ 实例管理（钥匙串） · 本地 Agent 管理 · 本地 Daemon 管理     │──写配置──┐
│  │ zenpie-client（管理 API 客户端，类型来自 zenpie-api）       │   │      │
│  └──────┬──────────────────────────┬──────────────────────┘   │      ▼
│         │ 管理 API + SSE            │ 管理 API + SSE      Claude Code / Codex / …
│         ▼                          │                          │推理请求
│  ┌─ zenpied（本地，纯净版或自定义）─┐ │                          │
│  │ 127.0.0.1:3625 / 3626          │◀┼──────────────────────────┘
│  │ 插件宿主 ← 编进来的插件 crate     │ │
│  └────────────────────────────────┘ │
└─────────────────────────────────────┼─────────────────────────────────┘
                                      │ 用户自己的反向代理（可选 HTTPS）
                                      ▼
                         ┌── zenpied（远端，同一个二进制）──┐
                         │ 推理面 /v1/*   管理面 /api/v1/* │
                         └────────────────────────────────┘
```

默认端口：推理面 3625、管理面 3626（dev 构建 3635 / 3636），避开 magpie 的 3425 和 birdie 的 3525/3526，迁移期间可以并存。

### 2.1 Daemon：`zenpied`

| 模块 | 内容 |
| --- | --- |
| 推理面 | `/v1/chat/completions`、`/v1/responses`、`/v1/messages`（含 `count_tokens`）、Gemini、`/v1/models`；IR 和协议转换、候选、回退、冷却、亲和、并发 |
| 上游 | provider、key、预设、模型目录、路由组；订阅账号由 `upstream` 插件提供 |
| 用量 | 账本和计价 |
| 插件宿主 | 构建清单、注册表、确认与启用、账号与凭证、刷新的 single-flight、panic 隔离、声明校验、视图和动作的转发（§3、§4） |
| 管理面 | `/api/v1/*` REST + SSE 事件流 `/api/v1/events` |
| 认证 | 管理 header（管理面）和 API Key（推理面），互相独立 |
| 存储 | 数据目录，原子写（临时文件 + fsync + rename）、文件锁、`lastgood` 回退；每个 JSON 顶层带 `version` |

技术栈见 §9。Daemon 的入口是库函数 `zenpied::main(build)`：主仓库的 `zenpied` bin 传入空的构建清单（纯净版），`zenpie-build` 生成的 `main.rs` 传入带插件的清单。Windows 上另有一个 bin `zenpiedw`（`#![windows_subsystem = "windows"]`，服务运行它，不弹控制台窗口），两个 bin 调用同一个入口。

### 2.2 桌面端：ZenPie Desktop

- **原生 UI**：gpui + gpui-kit。页面只调用 `desktop::ui`；gpui-kit 的 API 变化或停止维护时只改这一层。gpui-kit 的版本锁死，按固定节奏统一升级。
- **插件界面**：所有插件相关的界面都由 `desktop::decl` 根据 Daemon 返回的声明渲染，桌面端没有任何插件专属代码（§4）。
- **实例管理**、**本地 Agent 管理**、**本地 Daemon 管理**：职责同 birdie §2.2。本地 Agent 管理同样用声明扩展（birdie D37）；它和插件声明是两套东西（Agent 声明在桌面端本机，插件声明来自 Daemon），但共享渲染约束（纯文本、https 链接、来源标识）。
- **桌面集成**：gpui 不带这些，按下表组合：

  | 能力 | 做法 |
  | --- | --- |
  | 托盘、菜单 | `tray-icon`、`muda` |
  | 钥匙串 | `keyring` |
  | 单实例 | 自己用本机 socket 实现（同时把第二次启动的参数转给第一个实例） |
  | 通知 | 各平台的通知 crate，封装在 `desktop::platform` |
  | 打包、签名、自动更新 | `cargo-packager` 及其更新器（更新包签名校验）；安装包里带同版本的纯净版 `zenpied` |

- **bundle id**：正式版和 dev 构建各一个，dev 构建管理一套独立的本地 Daemon（服务名、数据目录、端口、钥匙串条目都分开）。具体 id 待决策（§13）。

### 2.3 运维子命令

| 子命令 | 作用 |
| --- | --- |
| `zenpied serve` | 启动（默认） |
| `zenpied admin-header list\|add\|remove\|rotate` | 管理各组管理 header；`add` / `rotate` 的明文只输出这一次 |
| `zenpied plugins list\|confirm <crate>@<version>` | 列出编进来的插件和确认状态；在服务器上直接确认 |
| `zenpied stop` | 请 Daemon 优雅退出 |
| `zenpied version [--json]` | 版本、`apiVersion`、`declVersion`、构建类型和插件清单 |
| `zenpied safe-mode clear` | 清除连续崩溃记录，下次正常加载插件（§3.6） |

除 `version` 的本地部分外，都经控制 socket 请运行中的 Daemon 执行，自己不读写数据文件（D26）。CLI 用 `clap`，不认识的参数直接报错退出。

## 3. 插件：Caddy 式构建（Rust）

### 3.1 种类与命名空间

一个插件 crate 可以注册多个**模块**，每个模块的 id 是 `<种类>.<名字>`：

| 种类 | 用途 | 开放时间 | 对桌面端的影响 |
| --- | --- | --- | --- |
| `upstream` | 订阅上游：授权、刷新、列模型、发请求、额度 | 首批（`zenpie-plugin` v0.1） | 账号、授权流程、账号设置、额度、动作、面板 |
| `middleware` | 请求和回复的处理：脱敏、改写、审计 | 预留 | 插件级设置、面板、状态 |
| `router` | 路由策略 | 预留 | 路由组编辑器里多一种策略，策略参数用设置 schema |
| `observer` | 只读的事件订阅：用量导出、告警 | 预留 | 插件级设置、状态 |

- 名字的规则同 provider id；`upstream` 模块提供的模型写作 `<名字>/<模型>`（例如 `codex/gpt-5-codex`），名字不能和已有的 provider 同名。
- 预留的种类在接口里先不出现，等第一个真实需求出现时再加进 `zenpie-plugin`，同时在 `zenpie-decl` 里加对应的插槽（§4.3）。命名空间在 v0 就定下来，以后加种类不需要改 id 规则。
- **确认按 crate 进行**：确认一个 crate 就是确认它注册的所有模块。

### 3.2 插件接口：`zenpie-plugin`

在主仓库的 `crates/zenpie-plugin`，独立发版（tag 形如 `zenpie-plugin-v0.1.0`），不依赖主仓库的其他 crate（`zenpie-decl` 除外，它同样独立发版）。

**依赖白名单**（公开接口里只能出现这些 crate 的类型）：

| crate | 理由 |
| --- | --- |
| `http` 1.x | 请求、回复、header 的通用类型，大版本多年不变 |
| `bytes` 1.x | 流式 body 的块 |
| `futures-core` 0.3 | `Stream` trait |
| `serde` 1.x、`serde_json` 1.x | 设置值、协议 body |
| `tracing` 0.1 | 日志门面；宿主装的 layer 负责加 `plugin=<id>` 和凭证打码 |
| `zenpie-decl` | 界面声明 |

插件自己的实现可以依赖别的 crate，包括 `tokio` 1.x（宿主使用同一个 tokio 1.x 运行时），但它们不能出现在公开接口里；插件也不能依赖主仓库的其他 crate（`zenpie-build` 检查，§3.4）。

**HTTP 由宿主提供**：插件不自己建 `reqwest::Client`。这样代理（环境变量、按 provider 指定）、额外 CA、超时、日志打码都在宿主统一处理，插件也不会把 reqwest 的大版本绑进接口。

```rust
// crate zenpie-plugin（示意）
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type Body = Pin<Box<dyn Stream<Item = Result<Bytes, BoxError>> + Send>>;

/// 宿主给插件的能力
pub trait Host: Send + Sync {
    fn data_dir(&self) -> &Path;                         // <data-dir>/plugins/<crate>/，已创建
    fn http(&self) -> Arc<dyn HttpClient>;               // 遵循代理设置；没有总超时，由调用方控制
    fn settings(&self, scope: Scope<'_>) -> Settings;    // 插件级或账号级设置，已补默认值、已解密
    fn emit(&self, event: decl::Event);                  // 进度、状态变化、界面失效（§4.6）
    fn sleep(&self, d: Duration) -> BoxFuture<'static, ()>;
}

pub trait HttpClient: Send + Sync {
    fn send(&self, req: http::Request<Body>)
        -> BoxFuture<'_, Result<http::Response<Body>, Error>>;
}

/// 注册：宿主在 crate 作用域里调用插件的注册函数
pub struct Registrar { /* 宿主私有 */ }
impl Registrar {
    pub fn upstream<F>(&mut self, name: &str, factory: F)
    where F: Fn(Arc<dyn Host>) -> Result<Box<dyn Upstream>, Error> + Send + Sync + 'static;
}

pub trait Upstream: Send + Sync {
    fn info(&self) -> decl::UpstreamInfo;  // 名称、协议、授权方式、设置 schema、能力、动作、面板（§4.4）
    fn authorize<'a>(&'a self, method: &'a str) -> BoxFuture<'a, Result<AuthStart, Error>>;
    /// paste：input 是用户粘贴的原文；device：input 为空，插件轮询厂商直到完成或过期
    fn finish<'a>(&'a self, auth_id: &'a str, input: &'a str) -> BoxFuture<'a, Result<Credential, Error>>;
    fn refresh<'a>(&'a self, c: &'a Credential) -> BoxFuture<'a, Result<Credential, Error>>;
    fn models<'a>(&'a self, c: &'a Credential) -> BoxFuture<'a, Result<Vec<Model>, Error>>;
    fn call<'a>(&'a self, c: &'a Credential, req: Request) -> BoxFuture<'a, Result<http::Response<Body>, Error>>;

    // 可选能力：默认 Unsupported；info().capabilities 必须和实际实现一致，宿主加载时核对
    fn quota<'a>(&'a self, _c: &'a Credential) -> BoxFuture<'a, Result<decl::Quota, Error>> { unsupported() }
    fn view<'a>(&'a self, _q: ViewQuery<'a>) -> BoxFuture<'a, Result<decl::View, Error>> { unsupported() }
    fn action<'a>(&'a self, _a: ActionCall<'a>) -> BoxFuture<'a, Result<decl::ActionResult, Error>> { unsupported() }
}
```

- **为什么用 `BoxFuture` 而不是 `async fn`**：宿主要把插件当 trait 对象（`Box<dyn Upstream>`）保存，原生的 `async fn` in trait 不能做成 trait 对象。插件作者可以用 `async-trait` 之类的宏少写样板，接口本身不依赖它。
- **`Credential`**、**`AuthStart`**、**统一错误**（`needs_reauth`、带 `retry_after` 的 `quota_exhausted`、`refused`、`device_unavailable`、`state_mismatch`、`auth_expired`、`invalid_input`、`unauthorized`）、`parse_callback`、PKCE 辅助：字段和语义同 birdie `pkg/plugin` v0.1。错误码定义在 `zenpie-decl`，桌面端据此显示。
- **插件 crate 的写法**：

  ```rust
  // zenpie-plugin-x 的 lib.rs（示意）
  zenpie_plugin::export! {
      fn register(r: &mut Registrar) {
          r.upstream("codex", |host| Ok(Box::new(Codex::new(host)?)));
      }
  }
  ```

  `export!` 只生成一个固定名字的公开函数 `__zenpie_register`，以及插件编译时的 `zenpie-plugin` 版本常量 `__ZENPIE_PLUGIN_API`（宿主核对）。没有链接期魔法。

**版本策略**：v0 阶段不承诺兼容，插件要求的 `zenpie-plugin` 次版本必须和 `zenpied` 用的一致；用真实插件跑通（含一个需要会话复用的上游）之后发 v1，此后按语义化版本，同一主版本只加不改。Cargo 允许同一个 crate 的两个不兼容版本同时出现在依赖图里，那样会在编译时报难懂的“类型不匹配”；所以 `zenpie-build` 在编译前先检查并给出明确的提示（§3.4）。

### 3.3 构建清单与 id 绑定（D11）

Rust 没有 Go 的 `debug.ReadBuildInfo`，所以由 `zenpie-build` 生成构建清单，编进二进制：

```rust
// zenpie-build 生成的 main.rs（勿手改）
fn main() -> std::process::ExitCode {
    zenpied::main(zenpied::Build {
        kind: zenpied::BuildKind::Custom,
        // 所有插件 crate 的名字、版本、来源、校验和，取自 Cargo.lock
        manifest: include_str!("zenpie-build.manifest.json"),
        plugins: &[
            zenpied::PluginCrate {
                name: "zenpie-plugin-codex",
                register: zenpie_plugin_codex::__zenpie_register,
                plugin_api: zenpie_plugin_codex::__ZENPIE_PLUGIN_API,
            },
        ],
    })
}
```

- 宿主为每个 `PluginCrate` 建一个 `Registrar`，作用域就是这个 crate；它注册的所有模块 id 都记在这个 crate 名下。插件没法替别的 crate 注册，也没法冒充别的 crate。
- 启动时拒绝：同一个 id 被两个 crate 注册；同一个 crate 重复注册同一个 id；id 不合法；`plugin_api` 和宿主的 `zenpie-plugin` 次版本不一致（v0）。拒绝时列出相关的 crate。
- **来源**：crates.io（名字 + 版本 + 校验和）、git（URL + commit）、本地路径。本地路径的插件内容不固定，清单里标为 `path`，插件页和启动日志都显示“本地路径构建，内容未固定”。
- `GET /api/v1/info` 的 `build` 和 `plugins` 来自这份清单，不是插件自己报的。另外用 `cargo auditable` 把完整的依赖列表嵌进二进制，第三方工具也能核对。

### 3.4 构建工具 `zenpie-build`

```sh
zenpie-build --zenpie 0.4.0 \
  --with zenpie-plugin-codex@0.3.1 \
  --with zenpie-plugin-x=git+https://github.com/<org>/zenpie-plugin-x?rev=<commit> \
  --with zenpie-plugin-y=../zenpie-plugin-y \
  --out ./zenpied
# 或者用一份可提交、可复现的清单：
zenpie-build --config plugins.toml --out ./zenpied
```

做的事：

1. 在 `<out>.build/` 生成一个 Cargo 工程：`Cargo.toml`（`zenpied = "=<版本>"` 精确版本、各插件依赖、`[profile.release]` 里 `panic = "unwind"`）、`main.rs`、Windows 上另有 `zenpiedw` 的 bin。
2. 生成 `Cargo.lock`，再跑 `cargo metadata` 做构建前检查（见下表）。
3. 列出插件（解析后的 crate、版本、来源）和风险说明，要求确认：终端里输入 `yes`；非交互时必须带 `--accept-community-plugins=yes`，否则失败，什么都不构建。
4. `cargo build --release --locked`，然后把 `Cargo.toml`、`Cargo.lock`、`main.rs`、构建清单留在 `<out>.build/`，用于复现。
5. 没有 `--with` 时直接编主仓库的 `zenpied`，产物和官方纯净版相同（`build: official`）。

**构建前检查**（全部基于 `cargo metadata` 的解析结果）：

| 检查 | 做法 |
| --- | --- |
| 插件不依赖主仓库 | 插件的依赖子图里出现 `zenpied`、`zenpie-core`、`zenpie-api` 等主仓库 crate 就失败，列出谁依赖了什么；只允许 `zenpie-plugin` 和 `zenpie-decl` |
| `zenpie-plugin` 只有一个版本 | 图里出现两个不兼容的版本时失败，说明是哪个插件要求了哪个版本，而不是让 rustc 报类型不匹配 |
| 用的就是要的 zenpied | 解析出的 `zenpied` 版本必须等于 `--zenpie` |
| v0 次版本一致 | 插件要求的 `zenpie-plugin` 的 `0.Y` 必须和 `zenpied` 的一致 |
| 交叉编译可行（提示） | 目标是另一个平台、而插件的依赖里有 `links` 字段或用 `cc` / `cmake` 的构建脚本时，提示“可能需要目标平台的 C 工具链”并列出这些 crate；目标是 macOS 且依赖链接了系统 framework 时，提示改用方式 C 或 D |
| `panic = "unwind"` | 生成的工程固定这样写；用户手写工程时，由 Daemon 启动检查兜底（D14） |

**编译时间**：带插件的构建用 `lto = "thin"`、适中的 `codegen-units`，不追求极限体积；构建向导和 Docker 都使用持久的 `target` 目录和 cargo 注册表缓存，第二次构建只编改动的 crate。

### 3.5 构建方式与发布（D27、D28）

| 方式 | 需要 | 产出 | 说明 |
| --- | --- | --- | --- |
| A. Docker → 镜像 | Docker（BuildKit） | 自定义 `zenpied` 镜像 | 远端部署；镜像架构跟随 `--platform` |
| B. Docker → 二进制 | Docker（BuildKit） | 任意平台的 `zenpied` | 构建镜像里有固定版本的 Rust、`zenpie-build`、zig 和 `cargo-zigbuild`。Linux（glibc / musl）、Windows（`*-windows-gnu`）可以直接交叉编译；macOS 目标只有在依赖不链接系统 framework 时才行（D29），M0 验证 |
| C. 本机 Rust | 与主仓库相同的工具链 | 本机平台的 `zenpied` | 直接运行 `zenpie-build` |
| D. GitHub Actions 模板 | GitHub 账号 | 三个平台的二进制（可选镜像） | 主仓库提供模板仓库：改 `plugins.toml`、推送，原生 runner 分别构建；本机不需要装任何东西，也不受 macOS 交叉编译的限制 |

官方产物一律是纯净版，不经过 `zenpie-build`。安全提示在四种方式里同样生效：非交互构建必须显式带 `ACCEPT_COMMUNITY_PLUGINS=yes` / `--accept-community-plugins=yes`。

`Dockerfile` 的结构同 birdie §2.4（`build` → `bin`（scratch）→ 运行镜像），差别是构建阶段装的是 Rust、zig、`cargo-zigbuild`，并用 BuildKit 的 cache mount 缓存 `~/.cargo/registry` 和 `target`。

### 3.6 运行时：确认、启用、隔离

**确认和启用**【沿用 birdie §2.5】：

- 新出现的 crate（第一次编进来，或者同一个模块 id 换成了别的 crate）状态为 `unconfirmed`：不调用工厂函数，读不到 `info()`，请求返回 `plugin_unconfirmed`。`GET /api/v1/plugins` 对它只返回构建清单里的内容。
- 三种确认方式：桌面端（`PUT /api/v1/plugins/{crate}`，请求带上要确认的 crate、版本和来源，和正在运行的不一致返回 `409`）、`zenpied plugins confirm`、环境变量 `ZENPIE_TRUSTED_PLUGINS="crate@version ..."`（`*` 表示任意版本）。
- 同一 crate 换版本：照常服务，记下 `previousVersion`，启动日志和插件页显示版本变化。
- 确认和启用是两个状态；关掉的插件账号保留、模型不列出、请求 404。

**插件状态**（按顺序判断）：`conflict` → `unconfirmed` → `error` → `disabled` → `ready`。另有 `missing`：数据目录里有某个插件的账号或设置，但当前二进制里没有这个插件（例如重建时漏了）；账号保留、不可用，桌面端提示“重建时加入 <crate> 即可恢复”（§4.8）。

**panic 隔离**：

- 调用插件的每个入口都包一层：同步调用用 `std::panic::catch_unwind`，future 用 `AssertUnwindSafe(fut).catch_unwind()`，插件返回的回复体包一层 `Stream`，在 `poll_next` 里捕获 panic。覆盖工厂函数、`info`、`authorize`、`finish`、`refresh`、`models`、`call`、`quota`、`view`、`action`，以及回复体的读取和 drop。
- panic 时记日志（带回溯）、把账号标为 `error`（仍是候选，下次成功自动恢复）、返回 `plugin_error`；其他请求不受影响。
- 启动时用 `cfg!(panic = "unwind")` 检查；为 `abort` 时不加载任何插件，插件状态都是 `error`，原因写明。

**取消语义（Rust 特有）**：future 被 drop 就等于取消。所以：

- `refresh` 由宿主 `spawn` 成独立任务（最多 30 秒），同一账号同一时间只有一个，其他请求等它的结果；触发它的请求被取消时只是不再等，刷新照样完成，并且先写盘再使用。
- paste 的 `finish` 同样 `spawn`（最多 1 分钟）；device 的 `finish` 在后台任务里跑，直到完成、过期或被用户取消。
- 插件内部也要遵守：拿到新 refresh token 之后不能再有会被取消的等待点。这条写进 `zenpie-plugin` 的文档和 `zenpie-plugin-test`。

**阻塞与超时**：插件在异步代码里做阻塞 IO 会占住运行时的工作线程。宿主对每类调用设上限（`models`、`quota`、`view`、`action` 各自的超时），并在 `zenpie-plugin-test` 里检测明显的阻塞；是否把插件的 future 放到独立的 tokio 运行时（独立线程池）运行，M1 评估（§11）。

**连续崩溃保护（D15）**：Daemon 启动时写一个启动标记，正常运行 60 秒后清掉。连续 3 次启动后 60 秒内退出（标记没清掉）时，下一次以**安全模式**启动：不加载任何插件，其余功能照常；`GET /api/v1/info` 带 `safeMode: {reason, crashes}`，桌面端顶部显示横幅和“重新加载插件”按钮（等同 `zenpied safe-mode clear` 后重启）。服务管理器的自动重启（launchd、systemd、任务计划）保证进程能回来。

## 4. 插件对桌面端的影响：声明式界面

### 4.1 问题

插件只运行在 Daemon 里，但它不可避免地影响桌面端：

- **直接影响**：授权流程、账号设置、额度、后台任务进度、错误提示，以及插件自己想展示的信息和操作。
- **间接影响**：插件的模型出现在模型列表、路由组、Agent 的模型选择里；插件账号出现在用量记录里；插件被关掉、移除或换版本后，这些地方都要有合理的显示。
- **多实例**：桌面端同时连着多个实例，每个实例编进来的插件和版本都可能不同，同一个插件在两个实例上可能是两个版本。
- **来源不可信**：远端实例可能是别人构建的，它返回的声明不能当作可信的输入。
- **桌面端不能加载代码**：它是签名、公证、打包的 gpui 原生程序，插件没法往里加界面代码；如果某个插件需要改桌面端，用户就得连桌面端一起构建，这条路不可接受。

### 4.2 原则

| # | 原则 |
| --- | --- |
| P1 | **桌面端不认识任何具体插件**。没有插件 id 的硬编码，没有厂商相关的逻辑；`desktop` crate 不依赖 `zenpie-plugin` |
| P2 | **一切经 Daemon**。桌面端从不直接和插件或厂商通信；唯一的例外是在系统浏览器里打开 `https://` 授权地址 |
| P3 | **插件只描述，不执行**。只有数据：没有脚本、HTML、远程资源、自定义组件、自定义颜色 |
| P4 | **两道校验**（D19）。Daemon 校验插件给的声明；桌面端对 Daemon 给的声明再校验一遍 |
| P5 | **按实例隔离**。声明缓存的键是（实例，crate，版本，声明哈希）；切换实例就切换整套插件界面 |
| P6 | **逐节点降级**（D20）。看不懂的部分只影响它自己，不让整页失败 |
| P7 | **有边界、可辨认**（D21）。插件内容只出现在固定插槽里、带来源标识的框内；系统级的确认和输入从不由声明生成 |
| P8 | **插件拿不到桌面端的东西**。插件看不到桌面端本机的文件、钥匙串、Agent 配置；桌面端交给 Daemon 的只有用户在插件表单里填的值和粘贴的授权内容 |

### 4.3 插槽

插件的界面只能出现在下面这些位置。每个插槽有固定的布局和可用的声明类型，插件不能新开页面或改导航。

| 插槽 | 位置 | 插件能提供 | 系统固定提供（插件不能改） |
| --- | --- | --- | --- |
| 插件卡片 | 插件页列表 | 名称、描述、图标、主页 | “社区插件”标记、crate、版本、来源、校验和、状态、确认和启用开关、风险说明 |
| 插件详情 · 设置 | 插件页 | 插件级设置的 schema（`middleware` 等种类用） | 保存按钮、并发修改的冲突处理 |
| 插件详情 · 面板 | 插件页的一个标签页 | 一个受限视图（§4.4）和其中的动作 | 外框、标题栏的来源标识、刷新按钮 |
| 授权流程 | “添加账号”对话框 | 授权方式列表、每种的说明文字 | paste / device 的通用流程、域名显示、“浏览器显示无法访问是正常的”等说明、风险提示 |
| 账号列表 | 账号页 | 显示名、状态、状态说明 | 来源插件标识、重新授权、删除 |
| 账号详情 | 账号页 | 账号设置 schema、额度、一个受限视图、动作 | 外框；凭证从不显示 |
| 模型 | 模型列表、路由组、Agent 选模型 | 模型的显示名、上下文长度等元数据 | `kind=plugin` 标识、不计价说明 |
| 用量 | 用量页 | — | 插件账号列（显示名） |
| 进度与通知 | 全局 | 进度事件（标题、百分比、说明）、动作结果的提示文字 | 位置、样式、频率上限 |
| 错误 | 各处 | 统一错误码 + 原文 | 对应的按钮（重新授权、查看额度、去设置） |
| 路由策略（预留） | 路由组编辑器 | `router` 模块的名称和参数 schema | 编辑器本身 |

### 4.4 声明模型：`zenpie-decl`

`zenpie-decl` 是独立发版的纯数据 crate，只依赖 `serde`。`zenpie-plugin`（插件写）、`zenpie-api`（Daemon 传）、`desktop`（桌面端读）都用它，三方用的是同一份类型定义。

**组成**：

| 类型 | 内容 |
| --- | --- |
| `UpstreamInfo` | 名称、描述、主页、图标、协议（chat / responses / anthropic / gemini）、授权方式、设置 schema（区分插件级和账号级）、能力（quota / view / action）、面板列表、动作列表、用到的最低 `declVersion` |
| `AuthMethod` | id、种类（`paste` / `device`）、标签、说明 |
| `Setting` | key、标签、说明、类型（string / number / bool / enum / secret / string_list）、默认值、校验（必填、范围、长度、枚举值）、作用域（plugin / account） |
| `Quota` | 套餐名、若干窗口（名称、已用比例或数量、上限、单位、重置时间） |
| `Event` | `Progress`、`StatusChanged`、`Invalidate { slot }` |
| `View` | 受限视图：节点树（见下） |
| `Action` | id、标签、样式、可选的输入表单（`Setting` 列表）、可选的二次确认文案、是否危险 |
| `ActionResult` | 提示文字、要刷新的插槽、可选的新视图、可选的要打开的 `https://` 地址、错误 |
| `Text` | 本地化文本：`default`（英文）+ 各语言的译文 |
| `ErrorCode` | 统一错误码 |

**受限视图**：固定的节点集合，桌面端用 gpui-kit 组件一一对应地渲染。

```rust
// crate zenpie-decl（示意）
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Node {
    Section  { title: Text, children: Vec<Node> },
    Text     { text: Text, tone: Tone },               // 纯文本；Tone 只有 normal / muted / info / success / warning / danger
    KeyValue { items: Vec<KeyValue> },
    Table    { columns: Vec<Column>, rows: Vec<Vec<Cell>> },
    Meter    { label: Text, percent: f32, hint: Option<Text> },
    Chart    { kind: ChartKind, series: Vec<Series> }, // 折线 / 柱状，数据点有上限
    Badge    { text: Text, tone: Tone },
    Button   { action: ActionId },                     // 只能指向 UpstreamInfo 里声明过的动作
    Form     { fields: Vec<Setting>, submit: ActionId },
    Link     { label: Text, url: HttpsUrl },
    #[serde(other)]
    Unknown,                                           // 新版本的节点：旧桌面端显示“需要更新桌面端”
}
```

**限制**（Daemon 和桌面端各检查一次；超出时 Daemon 把插件或这次视图标为错误，桌面端拒绝渲染那一部分）：

| 项 | 上限 |
| --- | --- |
| 图标 | SVG，32 KB |
| 单段文本 | 2,000 字符；标签 80 字符 |
| 视图 | 节点 300 个、深度 6 层、表格 500 行、图表每个序列 1,000 个点；更多数据用分页动作 |
| 动作 | 每个模块 32 个；一次动作输入 64 KB |
| 事件 | 每个账号每秒 4 次，多余的由 Daemon 合并 |
| 视图和动作的调用 | 各自的超时（默认 10 秒 / 30 秒），超时显示“插件没有响应” |

### 4.5 动作回路

```
用户点插件面板里的按钮（或提交表单）
  → 桌面端：动作带二次确认文案时，先显示标准确认框（标题栏带插件名和“社区插件”标识）
  → POST /api/v1/plugins/{crate}/modules/{id}/actions/{action} {account?, input}
  → Daemon：动作是否声明过；input 按动作的表单 schema 校验（类型、必填、范围），不合格直接 400
  → Daemon：带超时调用插件的 action()，panic 隔离
  → Daemon：校验 ActionResult（文本长度、视图限制、URL 只能是带主机名的 https）
  → 桌面端：显示提示文字；刷新列出的插槽；有新视图就替换面板；
           有 URL 时显示域名，用户确认后交给系统浏览器打开
```

- 动作只能回到**同一个插件**，不能调用 Daemon 的其他管理 API，也不能指挥桌面端做别的事。
- 动作的 `input` 只包含用户在这个表单里填的值，桌面端不附带任何其他数据。
- 密文字段（`secret`）提交后不回显；`ActionResult` 里出现疑似凭证的字符串（`Bearer …`、JWT、`sk-` 前缀等）时 Daemon 打码。
- 动作和视图请求都记进 Daemon 日志（动作 id、账号、结果码、耗时），不记 input 的值。

### 4.6 事件与刷新

- 插件经 `Host::emit` 推送事件，Daemon 校验、限流、合并后转成 SSE：`plugin.progress`、`plugin.status`、`plugin.invalidate`（带插槽和账号），以及宿主自己发的 `plugin.changed`（确认、启用、状态变化）、`account.changed`。
- 桌面端收到 `invalidate` 只是把对应插槽标为过期，**用户正看着它时才重新请求**；没打开的面板不请求。插件因此没法用事件让桌面端高频请求 Daemon。
- 桌面端和每个实例各有一条 SSE；断线重连后，以 `GET /api/v1/plugins` 返回的声明哈希为准，变了就整套刷新。

### 4.7 版本协商与降级（D20）

- **两个版本号**：`apiVersion`（管理 API）和 `declVersion`（声明格式），都写成 `主.次`，在 `GET /api/v1/info` 里返回。声明的变化比管理 API 频繁，分开之后加一种节点不需要动管理 API 的版本。开发期（M1–M3）两者都是 `0.x`，桌面端和 Daemon 必须同版本；M3 发布时定为 `1.0`，此后同一主版本只增不改。
- **每个插件声明自己用到的最低 `declVersion`**；Daemon 加载时检查，高于 Daemon 支持的版本就把插件标为 `error`。桌面端支持的版本低于插件用的时，不拒绝整个插件，而是逐节点降级：

  | 看不懂的东西 | 桌面端怎么做 |
  | --- | --- |
  | 视图里的节点 | 这一处显示“此部分需要更新桌面端（需要 decl x.y）”，其余照常 |
  | 授权方式的种类 | 这种方式置灰并说明；其他方式照常可用 |
  | 设置项的类型 | 这一项只读显示原始值并说明；**保存时原样保留它的值**（设置更新用“只改提交的键”的语义，Daemon 不会因为桌面端没提交就删掉它） |
  | 动作结果里的字段 | 忽略这个字段，显示其余部分 |
  | 错误码 | 显示原文，按钮用通用的“查看详情” |

- `zenpie-decl` 的枚举都标 `#[non_exhaustive]` 并带 `#[serde(other)] Unknown`；结构体忽略未知字段。桌面端的这些行为都有测试：用一份“来自未来版本”的声明 fixture 渲染所有插槽，确认没有任何一处整页失败。

### 4.8 插件变化时的界面

| 情况 | Daemon | 桌面端 |
| --- | --- | --- |
| 新插件，未确认 | 只给构建清单的内容 | 插件卡片显示 crate、版本、来源和风险说明，名称和图标显示为“确认后可见”；确认框是系统界面 |
| 换了版本 | 照常服务，返回 `previousVersion` | 插件卡片提示“v0.3.1 → v0.4.0”和仓库链接；声明哈希变了，丢掉缓存重新渲染 |
| 被关掉 | 账号保留，模型不列出 | 账号和模型置灰；路由组里引用它的成员标出“插件已关闭” |
| 二进制里没有了（`missing`） | 账号和设置保留，不可用 | 账号置灰，提示重建时加入哪个 crate；构建向导预填这个 crate |
| 加载失败（`error`） | 给出原因 | 插件卡片显示原因；账号不可用；路由组里标出 |
| 声明不合法 | 插件标为 `error`，原因写明是哪一项 | 同上，插件开发者能直接看到哪一项超限 |
| 安全模式 | 所有插件不加载 | 顶部横幅、原因、“重新加载插件” |
| 不同实例上同一插件的版本不同 | 各自返回 | 按实例分别缓存和渲染，互不影响 |

### 4.9 安全

| 风险 | 处理 |
| --- | --- |
| 插件让桌面端打开任意链接 | 所有 URL（授权地址、`Link`、动作结果）只接受带主机名的 `https://`；Daemon 和桌面端各查一次；打开前显示域名（国际化域名同时显示 punycode 原文），用户确认后交给系统浏览器 |
| 恶意 SVG | Daemon 用 `usvg` 解析并重新序列化成规范化的 SVG，去掉脚本、外部引用、`<image>`、`foreignObject`；桌面端渲染前再解析一次，只当静态矢量图渲染 |
| 富文本注入 | 所有文本按纯文本显示；不支持 Markdown 和 HTML（以后要加，用自己实现的白名单子集，不加载图片） |
| 伪造系统界面 | 插件内容只出现在带“社区插件 · <插件名>”标识的框内；插件确认、构建确认、管理 header 和代理认证的输入框、Agent 接入的确认都是系统界面，声明里没有对应的能力 |
| 钓鱼式输入 | 插件的表单只能出现在插件面板、设置、动作输入框里，都在带来源标识的框内；表单提交只回到这个插件 |
| 凭证泄露到界面 | 凭证从不出现在管理 API 的响应里；密文设置只写不读（响应里只有 `secretsSet`）；视图、动作结果和事件里疑似凭证的字符串打码 |
| 刷屏、拖慢桌面端 | §4.4 的上限；事件限流和合并；只渲染可见的插槽 |
| 远端实例本身不可信 | 桌面端对远端返回的所有声明执行与 Daemon 相同的校验；远端实例的插件页另外说明“此实例的构建者不是你本人时，插件代码来源未知” |

### 4.10 本地化

- 所有用户可见的文本用 `Text { default, tr }`：`default` 是英文，`tr` 是语言标签到译文的表（`zh-Hans` 等）。桌面端按当前语言取，没有就用 `default`。
- 长度限制按每种语言分别检查。
- 插件提供的文本在界面上和 zenpie 自己的文案有区分（位于插件框内），避免用户误以为是官方文案。

### 4.11 渲染实现与插件作者的工具

- `desktop::decl` 是唯一的渲染器：每种节点对应 `desktop::ui` 里的一个组件，不直接调用 gpui-kit。新增节点时，渲染器、校验和降级测试一起改。
- **页面测试**：用 gpui 的无窗口测试驱动渲染器，按中、英和伪语言（`en-XA`，看截断）各跑一遍；覆盖每种节点、每个上限的边界和“来自未来版本”的 fixture。
- **插件作者的预览**：`zenpie-plugin-test` 提供 `dump_decl()`，把插件的 `UpstreamInfo` 和示例视图导出成 JSON；桌面端的开发工具 `zenpie-preview --decl <file>`（同 birdie 的 `birdie-preview`，用 mock 数据）直接渲染。插件作者不用构建 Daemon 就能看到自己的界面，也能看到校验报出的问题。
- **依赖守门**（D17）：一个 `cargo metadata` 驱动的测试确认 `desktop` 的依赖图里没有 `zenpie-plugin`、`zenpied` 和任何插件；`zenpied` 的依赖图里没有 gpui、gpui-kit。

### 4.12 明确不支持

- 插件自带页面、自定义组件、WebView、脚本、样式和颜色。
- 插件让桌面端读写本机文件、钥匙串、Agent 配置，或者监听端口。
- 插件之间互相调用，或者插件调用 Daemon 的管理 API。

需要新的界面能力时：在 `zenpie-decl` 加一种声明类型，Daemon 和桌面端一起实现，`declVersion` 升次版本，旧桌面端按 §4.7 降级。

## 5. 实例与 Agent【沿用 birdie §3】

- **Agent 在实例之间切换**：每个 Agent 先选目标实例再选模型；切换时先检测推理地址连通且 `/healthz` 返回的 `instanceId` 一致，再签发新 key、改写配置、清理旧 key；不同 Agent 可以用不同实例；目标实例离线时不自动切换。流程和失败处理同 birdie §3.1。
- **能力归属**：provider、key、路由组、用量、插件、订阅账号归 Daemon；Agent 发现和配置改写归桌面端；订阅新授权的浏览器一侧归桌面端，token 和 PKCE 在 Daemon。
- **Agent 用声明扩展**：一个 Agent 是一份声明，桌面端有通用引擎；非内置的声明按“等同代码”对待，要确认，内容变了重新确认。和插件声明一样，桌面端的引擎是唯一的执行者，声明不能自带代码。
- **保格式编辑**：JSON / JSONC、TOML、YAML、env。TOML 用 `toml_edit`；JSONC 用支持 CST 编辑的解析器；YAML 的保格式编辑在 Rust 生态里较弱，需要自己实现一个只改指定键的编辑器，或者从 magpie / birdie 的 `edit` 移植算法（§11）。BOM、CRLF、注释、尾逗号、解析失败时原文件不动等测试照 birdie 的 `pkg/edit` 移植。

## 6. 通信与 API【沿用 birdie §4，只写 Rust 下的差别】

### 6.1 两个平面

| 平面 | 路径 | 凭证 | 默认监听 |
| --- | --- | --- | --- |
| 推理面 | `/v1/*` 等各协议路径 + `/healthz` | API Key | `127.0.0.1:3625` |
| 管理面 | `/api/v1/*` + `/healthz` | 管理 header | `127.0.0.1:3626` |

- 两个平面各自一个 axum `Router`、各自一个 listener，路由层面互不可达。
- 流式响应：`X-Accel-Buffering: no`、`Cache-Control: no-cache`，每个事件立即 flush；开始输出后上游 15 秒无内容发心跳；首字节前最多等 55 秒（`firstByteTimeout`）。管理面 SSE 同样处理。
- `/healthz` 只有在所有状态加载完、所有 listener 都在监听之后才返回 200。

### 6.2 管理 API 约定

- REST + JSON，SSE 推送。**契约就是 Rust 类型**：请求和响应结构放在 `zenpie-api`（引用 `zenpie-decl`），`zenpie-client` 是桌面端用的客户端。以后要对外开放时，用 `utoipa` 一类的工具从类型导出 OpenAPI。
- 握手：`GET /api/v1/info` 返回 `version`、`apiVersion`、`declVersion`、`capabilities`、`instanceId`、`hostname`、`build`、`plugins`、`safeMode`。
- 兼容规则同 birdie §4.2；`zenpie-api` 的结构体忽略未知字段，枚举带 `Unknown`。

### 6.3 插件相关的管理 API

| 方法和路径 | 说明 |
| --- | --- |
| `GET /plugins`、`GET /plugins/{crate}` | crate、版本、来源、校验和、状态、确认方式、模块列表；确认后带每个模块的声明和声明哈希 |
| `PUT /plugins/{crate}` | `{confirm?: {crate, version, source}, enabled?}` |
| `GET` / `PUT /plugins/{crate}/modules/{id}/settings` | 插件级设置（按 schema 校验，带 `revision`） |
| `GET /plugins/{crate}/modules/{id}/views/{panel}?account=` | 受限视图 |
| `POST /plugins/{crate}/modules/{id}/actions/{action}` | 动作 |
| `GET /accounts`、`GET /accounts/{id}` | 账号，不含凭证 |
| `POST /accounts/authorize`、`POST /accounts/authorize/{authId}/paste`、`DELETE /accounts/authorize/{authId}` | 新授权 |
| `PUT /accounts/{id}/settings`、`DELETE /accounts/{id}` | 账号设置、删除 |
| `GET /accounts/{id}/quota` | 额度（插件实现了 `quota` 才有） |

控制 socket 只开放 `GET /plugins`、`PUT /plugins/{crate}` 和安全模式相关的操作。

## 7. 鉴权【沿用 birdie §4.3】

- 管理面：header 键值，默认 `X-Zenpie-Admin-Key`，多组，只存哈希（常量时间比较）；第一组由 `zenpied admin-header add` 生成；本地实例由桌面端安装服务后生成并存进钥匙串；`remove --revoke-keys` 连带吊销这台设备签发的 API Key；`rotate` 保持组 id 不变。
- 推理面：API Key，只存哈希，可以限定模型（限制在解析后的规范名上检查，覆盖 `count_tokens`、路由组成员等所有写法），归属签发它的组 id；清理旧 key 用 `name + keep` 两步。
- 状态文件读不出来时一律拒绝（不当作空），Daemon 拒绝启动。
- 日志、错误信息里不出现管理 header 的值和 API Key。

## 8. 订阅账号【沿用 birdie §5，供应商待定】

- 订阅上游都由 `upstream` 插件提供；账号只做**独立的新授权**（`paste` / `device`），不导入本机 Agent 已登录的账号，桌面端不读任何 Agent 的凭证文件。
- 账号按（模块 id，`Subject`）识别；凭证加密存储（`enc:v1:`），解不开的账号变成 `needs-reauth`，Daemon 照常启动。
- 插件的结果转成普通的上游回复：`needs_reauth` → 401（账号同时变成 `needs-reauth`）、`quota_exhausted` → 带 `Retry-After` 的 429、`refused` → 403、panic → 502。
- 首批对接哪些订阅（Codex / Claude 等），以及需要会话复用的上游（类似 birdie 的 Claude 订阅桥）在 `zenpie-plugin` 里怎么表达，待决策（§13）；后者确定之前 `zenpie-plugin` 不发 v1。

## 9. Rust 技术栈

| 领域 | 选择 | 说明 |
| --- | --- | --- |
| 异步运行时 | `tokio`（多线程） | |
| HTTP 服务端 | `axum` + `hyper` 1.x、`tower` | 两个平面两个 Router |
| HTTP 客户端 | `reqwest`（关闭默认特性，用 rustls） | 只在宿主内部用；插件经 `HttpClient` trait |
| TLS | `rustls` + `webpki-roots`，支持额外 CA 文件 | 不链接 OpenSSL 和系统证书库（D29）；企业代理的自签 CA 用配置加入 |
| 序列化 | `serde`、`serde_json` | 协议转换的 IR 用强类型，未知字段原样透传 |
| 保格式编辑 | `toml_edit`、JSONC 的 CST 解析器、自己实现的 YAML 键编辑 | 桌面端用（§5） |
| 状态文件 | 自己封装：`tempfile` 写临时文件 + fsync + rename、`fs4` 文件锁、`lastgood` | Windows 的 rename 窗口期照 birdie 的 `steady` 处理 |
| 控制 socket | `interprocess`：Unix socket（0600）/ Windows named pipe（DACL 只允许当前用户） | |
| 日志 | `tracing` + 自定义打码 layer + 按大小轮转的文件输出 | 插件的日志带 `plugin=<crate>/<id>` |
| CLI | `clap` | |
| 错误 | 库用 `thiserror`，bin 用 `anyhow` | |
| 桌面 UI | `gpui-kit`（锁定 gpui） | 经 `desktop::ui` 封装 |
| 桌面集成 | `tray-icon`、`muda`、`keyring`、`cargo-packager` | §2.2 |
| SVG | `usvg`（Daemon 规范化）、`resvg`（桌面端渲染） | |
| 本地化 | Fluent 或同类方案（桌面端）；插件文本用 `Text` | |
| 测试 | `cargo-nextest`、`insta`（快照）、本地假厂商服务器（用保存下来的真实字节） | 测试不访问网络、不碰真实的用户目录 |
| 供应链 | `cargo-deny`（许可证、重复版本、已知漏洞）、`cargo auditable` | CI 必跑 |
| 交叉编译 | `cargo-zigbuild`（Docker 构建镜像里） | §3.5 |

**工程规则**（从 birdie / magpie 的 lessons 继承，Rust 下同样成立）：

- 读失败、解析失败一律当作“未知”，不当作“空”；守门用的列表读不出来按拒绝处理。
- 不能随请求取消的操作一律 `spawn`（§3.6）；持锁时不 `.await`（clippy 的 `await_holding_lock` 设为 deny）。
- 测试结束前停掉它启动的任务和进程；测试等它要检查的状态，不等更早的信号。
- CI 在 macOS、Windows、Linux 上真的跑测试（不只是编译）；`cargo clippy` 三个平台各跑一遍。
- 用户可见的文字都经过翻译函数；页面测试按两种语言跑。
- 修复要带一个“没有修复就失败”的测试。

## 10. 仓库布局（建议）

```
zenpie/                         # Cargo workspace，主仓库不含任何订阅代码
├── rust-toolchain.toml
├── Cargo.toml                  # [workspace]，统一的依赖版本
├── crates/
│   ├── zenpie-decl/            # 独立发版：界面声明（纯数据，只依赖 serde）
│   ├── zenpie-plugin/          # 独立发版：插件接口、Host、Registrar、错误、OAuth 辅助
│   ├── zenpie-plugin-test/     # 独立发版：插件一致性测试、假厂商服务器、dump_decl
│   ├── zenpie-api/             # 管理 API 的请求和响应类型（引用 zenpie-decl）
│   ├── zenpie-client/          # 管理 API 客户端（桌面端用）
│   ├── zenpie-core/            # Daemon 核心：gateway、provider、group、usage、auth、store
│   ├── zenpie-host/            # 插件宿主：清单、注册表、确认、账号、隔离、声明校验
│   ├── zenpied/                # lib：zenpied::main(build)；bin：zenpied、zenpiedw（Windows）
│   ├── zenpie-build/           # 构建工具（对应 xcaddy）
│   ├── zenpie-edit/            # 保格式编辑
│   ├── zenpie-x/               # 两边共用的小工具（原子写、文件锁、lastgood、steady）
│   └── desktop/                # 桌面端
│       └── src/
│           ├── ui/             # 对 gpui-kit 的封装
│           ├── decl/           # 插件界面渲染器（§4.11）
│           ├── pages/
│           ├── instances/      # 实例管理、钥匙串
│           ├── agents/         # Agent 声明引擎（只改写 Agent 配置，不读凭证）
│           ├── daemonctl/      # 本地 Daemon 的安装、升级、构建向导
│           └── platform/       # 托盘、单实例、通知、更新
├── tools/zenpie-preview/       # 界面预览（mock 数据，含插件声明预览）
├── tests/
│   ├── deps/                   # 依赖守门测试（cargo metadata）
│   ├── e2e/                    # Daemon 端到端（含编进测试插件的构建）
│   └── fakeplugin/             # 测试用插件 crate
├── build/                      # Dockerfile、VERSION
├── templates/custom-build/     # GitHub Actions 自定义构建模板
└── docs/

zenpie-plugin-*/                # 独立仓库，社区插件
```

**依赖规则**（`tests/deps` 用 `cargo metadata` 守住）：

- `zenpie-decl` 只依赖 `serde`；`zenpie-plugin` 只依赖 §3.2 的白名单；两者都不依赖主仓库的其他 crate。
- `desktop` 不依赖 `zenpie-core`、`zenpie-host`、`zenpied`、`zenpie-plugin`，只经 `zenpie-client` 访问 Daemon，只用 `zenpie-decl` 的类型渲染插件界面。
- `zenpie-core`、`zenpie-host`、`zenpied` 不依赖 `desktop`、gpui、gpui-kit 和 Agent 相关代码。
- 主仓库不依赖任何插件（`tests/fakeplugin` 只在测试里用）；插件只依赖 `zenpie-plugin` 和 `zenpie-decl`（`zenpie-build` 检查）。
- `zenpie-x` 不依赖任何业务 crate。

**版本**：`zenpie-decl`、`zenpie-plugin`、`zenpie-plugin-test` 各自打 tag 发布到 crates.io；其余 crate 跟随主版本。`zenpie-build` 需要的 `zenpied` 发布到 crates.io，或者构建时以 git tag 作为来源（§13）。

## 11. 风险与验证

| 风险 | 对策 / 验证 |
| --- | --- |
| gpui 跟着 Zed 演进，API 变化快；gpui-kit 仓库的许可证字段未标明 | 锁定 gpui-kit 版本、按节奏统一升级，页面只调用 `desktop::ui`；M0 核实许可证 |
| GPU 渲染在虚拟机、远程桌面、没有 Vulkan 的老 Linux 上可能出问题 | M0 在三个平台和一台虚拟机里实测；界面和 Daemon 解耦，必要时可以换渲染框架（cpui 作为备选） |
| 托盘、单实例、更新等要自己组合 | M0 的技术验证覆盖托盘、钥匙串、单实例、打包和一次自动更新 |
| 自定义构建慢、工具链大 | Docker 缓存、持久 `target`、GitHub Actions 模板；M0 实测冷编译和增量编译的时间 |
| macOS 目标的交叉编译 | M0 用 `cargo-zigbuild` 在 Linux 上编出 macOS 的 `zenpied` 并在真机运行；不行就让 macOS 的自定义构建只走方式 C / D |
| 插件阻塞运行时 | M1 评估把插件 future 放到独立 tokio 运行时的成本（流式 body 要跨运行时转发）；至少保证每类调用有超时 |
| 进程级崩溃无法隔离 | 连续崩溃后的安全模式（D15）；风险说明里写明 |
| YAML 保格式编辑的生态弱 | M2 前评估现有 crate，不够就自己实现只改指定键的编辑器 |
| `zenpie-plugin` 接口没被真实的复杂上游验证 | v0 不承诺兼容；需要会话复用的上游确定之后再发 v1 |

## 12. 分期

| 阶段 | 内容 | 完成标准 |
| --- | --- | --- |
| M0 技术验证 | gpui-kit 窗口外壳（侧边栏、表格、图表、设置页）在三个平台运行；托盘、钥匙串、单实例、打包；`zenpie-build` 原型：生成工程 → 检查 → 构建，编进一个最小插件；插件声明的端到端：插件 `info()` → Daemon 校验 → API → 桌面端渲染一个面板和一个动作；`cargo-zigbuild` 交叉编译三个平台 | 每一项有明确结论；三个平台的截图；冷编译和增量编译的时间 |
| M1 Daemon | 推理面核心、API Key 类 provider、路由组、用量、管理 API（独立端口）、两套认证、运维子命令、控制 socket；`zenpie-decl` 和 `zenpie-plugin` v0、插件宿主（清单、确认、隔离、安全模式）、`zenpie-build`；用一个私有的插件原型验证接口 | 手动配置 Agent 后能用；curl 加管理 header 能完成所有管理操作；`zenpie-build` 编进插件原型并完成新授权和一次对话；人为制造 panic、阻塞、未确认、不合法声明，都有测试报错 |
| M2 桌面端 + 本地 | 桌面端主要页面、`desktop::ui`、本地 Daemon 的安装和升级、Agent 声明引擎和首批 Agent；插件页、授权流程、账号设置、额度（`desktop::decl` 的基础插槽）；`zenpie-preview` | 新用户只用桌面端就能完成安装、添加 provider、接入 Agent；插件原型的界面完全由声明生成 |
| M3 多实例 + 插件生态 | 多实例、Agent 在实例间切换；首个公开的订阅插件；受限视图和动作、逐节点降级、“来自未来版本”的测试；构建向导、Dockerfile、GitHub Actions 模板；`apiVersion`、`declVersion` 定为 `1.0` | 一个桌面端同时管理本地和两个以上远端实例；两个实例上同一插件的不同版本各自正确显示；旧桌面端连新 Daemon 时，插件界面只在新节点处降级 |
| M4 扩展 | 需要会话复用的订阅上游、`zenpie-plugin` v1；按需开放 `middleware` / `router` / `observer` 种类及其插槽 | — |

## 13. 待决策事项

1. **命名**：本文暂用 `zenpied`（Daemon）、`zenpie-build`、ZenPie Desktop、环境变量前缀 `ZENPIE_`、管理 header `X-Zenpie-Admin-Key`、默认端口 3625/3626（dev 3635/3636）。bundle id 建议正式版 `io.github.zenappdev.zenpie`，dev 构建加 `.dev`。
2. **产品范围**：是否完整沿用 birdie 的 Agent 接入（声明引擎）、多实例、订阅授权；首批对接哪些订阅。
3. **`zenpied` 的发布渠道**：发布到 crates.io（`zenpie-build` 解析版本最简单），还是只以 git tag 作为来源（不占 crates.io 的名字，但构建要访问 GitHub）。
4. **插件 future 是否放到独立 tokio 运行时**：M1 评估后定。
5. **Daemon 和桌面端是否分开发版**：同 birdie 待决策的第 1 条，M3 前根据发版频率再定。
