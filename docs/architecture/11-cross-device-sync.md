# 多设备同步

## 这篇讲什么

多设备同步通过你自己的私有 GitHub 仓库，在你的几台电脑之间来回同步配置、指令规则，以及可选的加密密钥。它和「远程服务器」不是一回事：后者是运行期连接另一台机器上的服务，见 [06-multi-instance-federation.md](06-multi-instance-federation.md)。这篇写给要开启同步、或者要排查同步冲突的人。

## 规则

**1. 只同步到用户自己的私有 GitHub 仓库。** 检查仓库是不是私有由同步插件负责：插件在每次读取和推送前都核验仓库标记为私有，公开仓库直接拒绝。宿主只在连通性测试里读这个标记。

**2. 传输由 `tools-git-sync` 插件通过宿主的 HTTPS 完成。** 插件声明允许访问的域名，用宿主提供的 HTTP 能力调用 GitHub API。宿主不启动系统的 `git` 或 `ssh`，用户的电脑上不需要装 Git。

**3. 默认关闭。** 没配置远程仓库、没打开开关时，同步相关的定时任务不做事。密钥同步也是单独的开关，默认不开。

**4. 密钥和令牌是权限受限的文件。** 上传令牌保存在 `data/sync-git.token`，同步恢复口令保存在 `data/sync.key`，都是 `0600` 文件，都不会进仓库（见 [ADR-0022](../adr/0022-Store-all-secrets-as-0600-files-under-zenpie-dat.md)）。令牌和同步密钥也可以从环境变量读，宿主先看环境变量再读文件，见 [`crates/zenpie-x/src/sync/crypto.rs`](../../crates/zenpie-x/src/sync/crypto.rs) 的 `load_from_env_or_file`。

**5. 锁、同步密钥和密钥信封留在宿主。** 同步过程持有 `run/sync.lock`，同一时刻只有一个进程在同步。恢复口令的派生、加密信封 `secrets/secrets.enc.json` 的生成和开启都在宿主里完成，插件只拿到文件哈希和时间戳，看不到明文也看不到密文。

**6. 自动同步默认开启，到达检查周期就双向同步一次。** 两台电脑交换配置本来就要来回跑，后台自动做比每次手动更实际。关掉自动同步后，到点只做只读的远端检查，不改本机文件。周期、各项开关和冲突策略的默认值在 [`crates/zenpie-x/src/sync/plan.rs`](../../crates/zenpie-x/src/sync/plan.rs) 的 `SyncConfig::default`。

## 哪些内容不会同步

密钥、令牌、主密钥、远程服务器的管理密钥、插件安装包、缓存、日志和运行状态都不会进仓库，AI 工具自己的配置文件也不会。完整清单由 [`crates/zenpie-x/src/sync/paths.rs`](../../crates/zenpie-x/src/sync/paths.rs) 的 `is_hard_excluded` 决定，加新文件前先看它。

## 冲突怎么处理

**三方比较。** 每次比较需要三份哈希：上次同步时的基线、本机当前内容、远端当前内容。基线存在本机的状态文件里，远端的内容每次拉取时现算，不落盘。三份哈希决定这个文件是没变、只有远端改了、只有本机改了，还是两边都改了。

**默认较新的那方胜出。** 按文件最近一次内容变化的时间比，较新的一方保留。也可以改成逐个文件手动决定：这时同步会暂停，等你对每个冲突文件选保留本机版本还是采用远端版本。

**谁来算合并计划。** 同步插件如果声明自己会算，宿主直接采用它返回的结果，不再自己复核；插件没声明时由宿主自己算，入口是 [`crates/zenpie-gateway/src/gateway/sync/plugin_transport.rs`](../../crates/zenpie-gateway/src/gateway/sync/plugin_transport.rs) 的 `fallback_plan_merge`，三方判定在 [`crates/zenpie-x/src/sync/plan.rs`](../../crates/zenpie-x/src/sync/plan.rs) 的 `compute_three_way`。

**跨系统路径。** 导出时把本机路径改写成 `$HOME/...`、`$ZENPIE_HOME/...` 这类逻辑前缀，换一台机器再还原成那台机器的路径。无法改写成本机已知前缀的裸绝对路径会被拦下，提示改成只保留本机。`$REPO_ROOT` 前缀的转换逻辑已经写好，但目前还没有调用方传进来，只有单元测试覆盖。

**导出格式固定。** 导出的 JSON 按键名升序、两空格缩进、统一 LF 换行序列化，避免换行差异被当成文件改动。实现在 [`crates/zenpie-x/src/sync/paths.rs`](../../crates/zenpie-x/src/sync/paths.rs) 的 `canonical_json_bytes`。

## 命令与界面

- **命令行**：`zenpie sync` 的子命令是 `init`、`test`、`status`、`fetch`、`pull`、`push`、`resolve`。`init` 绑定远程仓库，可以给仓库位置、分支、令牌、是否同步密钥、恢复口令和设备名；`pull` 不加参数只预览变更。参数定义见 [`crates/zenpie/src/cli.rs`](../../crates/zenpie/src/cli.rs) 的 `SyncCommand`。
- **管理接口**：`/api/v1/sync/*` 挂在管理鉴权下，处理函数见 [`crates/zenpie-gateway/src/gateway/sync/http.rs`](../../crates/zenpie-gateway/src/gateway/sync/http.rs)。
- **桌面端**：所有操作都在「设置 → 多设备同步」。
