# wasmi spike

验证 [Core Wasm ABI 规范](../../docs/architecture/03-plugin-abi.md) 在 `wasmi` 2.0.5 上可行，并采集第 2、4、5 项待决策所需的数据。
结论与数据见 [docs/knowledge/wasmi-spike-results.md](../../docs/knowledge/wasmi-spike-results.md)。

| 目录 | 内容 |
| --- | --- |
| `guest/` | 插件侧：手写的最小 SDK 胶水（自定义段、导入、收件箱 `take`、提前返回 `return`）与若干导出 |
| `host/` | 宿主侧：链接器、`call_resumable` 驱动器、fuel 分片，以及 M0–M12 实测 |

## 跑法

需要 rustup（仓库的 `rust-toolchain.toml` 指定 `nightly` 渠道）与 `wasm32-unknown-unknown` 目标：

```bash
rustup target add wasm32-unknown-unknown

cd guest
mkdir -p ../artifacts
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/zenpie_spike_guest.wasm ../artifacts/guest-small.wasm
cargo build --release --target wasm32-unknown-unknown --features fat
cp target/wasm32-unknown-unknown/release/zenpie_spike_guest.wasm ../artifacts/guest-fat.wasm
RUSTFLAGS="-C link-arg=-zstack-size=262144" cargo build --release --target wasm32-unknown-unknown --target-dir target-stack
cp target-stack/wasm32-unknown-unknown/release/zenpie_spike_guest.wasm ../artifacts/guest-small-stack256k.wasm

cd ../host
cargo run --release                      # 输出 Markdown 格式的实测报告
CC=/usr/bin/false cargo build --release  # 零 C 编译断言
```
