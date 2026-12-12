// context-lint 的行为测试：每条规则都要在真实违规上失败，在合规写法和存量违规上通过。
// 运行：node --test scripts/
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";
import { assertMonochromeSanitized } from "./sync-icons.mjs";

const SCRIPT = join(dirname(fileURLToPath(import.meta.url)), "context-lint.mjs");
const roots = [];
after(() => roots.forEach((r) => rmSync(r, { recursive: true, force: true })));

const SOURCE = Array.from({ length: 12 }, (_, i) => `pub fn handler_${i}(x: u32) -> u32 { x + ${i} }`).join("\n");

function repo(files) {
  const root = mkdtempSync(join(tmpdir(), "context-lint-"));
  roots.push(root);
  const g = (...args) =>
    execFileSync("git", ["-c", "user.email=t@t", "-c", "user.name=t", ...args], { cwd: root, encoding: "utf8" }).trim();
  g("init", "-q");
  write(root, { "package.json": JSON.stringify({ scripts: { "context:check": "x" } }), ...files });
  g("add", "-A");
  g("commit", "-qm", "base");
  return { root, base: g("rev-parse", "HEAD") };
}

function write(root, files) {
  for (const [path, content] of Object.entries(files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), content);
  }
}

function lint(root, ...args) {
  const r = spawnSync(process.execPath, [SCRIPT, ...args], { cwd: root, encoding: "utf8" });
  return { code: r.status, out: r.stdout + r.stderr };
}

const fence = (body) => "```rust\n" + body + "\n```\n";

test("新增指向不存在路径的引用会失败，现有路径和通配通过", () => {
  const { root, base } = repo({ "crates/a/src/lib.rs": "", "docs/x.md": "见 `crates/a/src/lib.rs` 和 `crates/a/src/*.rs`。\n" });
  assert.equal(lint(root, "--base", base).code, 0);
  write(root, { "docs/x.md": "见 `crates/a/src/gone.rs`。\n" });
  const r = lint(root, "--base", base);
  assert.equal(r.code, 1);
  assert.match(r.out, /docs\/x\.md:1 .*crates\/a\/src\/gone\.rs/);
});

test("删除被文档引用的文件会让引用失效并失败", () => {
  const { root, base } = repo({ "crates/a/src/lib.rs": "", "docs/x.md": "见 `crates/a/src/lib.rs`。\n" });
  rmSync(join(root, "crates/a/src/lib.rs"));
  assert.equal(lint(root, "--base", base).code, 1);
});

test("协议方法名和分支名示例不算路径", () => {
  const { root, base } = repo({ "tools/t.rs": "", "docs/x.md": "调用 `tools/list`，分支 `docs/adr-abi`。\n" });
  assert.equal(lint(root, "--base", base).code, 0);
});

test("不存在的 npm 脚本和 crate 会失败，cargo tree 的依赖包不算", () => {
  const { root, base } = repo({
    "crates/a/Cargo.toml": '[package]\nname = "zenpie-a"\n',
    "docs/x.md": "跑 `npm run context:check`、`cargo test -p zenpie-a`、`cargo tree -p keyring`。\n",
  });
  assert.equal(lint(root, "--base", base).code, 0);
  write(root, { "docs/x.md": "跑 `npm run nope` 和 `cargo build -p zenpie-b`。\n" });
  const r = lint(root, "--base", base);
  assert.equal(r.code, 1);
  assert.match(r.out, /npm run nope/);
  assert.match(r.out, /zenpie-b/);
});

test("代码块抄写源码会失败，链接源文件通过", () => {
  const { root, base } = repo({ "crates/a/src/lib.rs": SOURCE, "docs/x.md": "见 `crates/a/src/lib.rs`。\n" });
  write(root, { "docs/x.md": "# X\n\n" + fence(SOURCE.split("\n").slice(2, 11).join("\n")) });
  const r = lint(root, "--base", base);
  assert.equal(r.code, 1);
  assert.match(r.out, /docs\/x\.md:3 的代码块与 `crates\/a\/src\/lib\.rs`/);
});

test("少于阈值行数的代码片段不算抄写", () => {
  const { root, base } = repo({ "crates/a/src/lib.rs": SOURCE });
  write(root, { "docs/x.md": fence(SOURCE.split("\n").slice(0, 7).join("\n")) });
  assert.equal(lint(root, "--base", base).code, 0);
});

test("常驻上下文超限会失败，统计包含 CLAUDE.md 的 @ 引入", () => {
  const { root, base } = repo({ "AGENTS.md": "短\n", "CLAUDE.md": "@AGENTS.md\n@extra.md\n" });
  write(root, { "extra.md": "x".repeat(7000) });
  const r = lint(root, "--base", base);
  assert.equal(r.code, 1);
  assert.match(r.out, /extra\.md 7000 B/);
});

test("已超限的常驻上下文不变大时通过，变大时失败", () => {
  const { root, base } = repo({ "AGENTS.md": "x".repeat(7000) });
  assert.equal(lint(root, "--base", base).code, 0);
  write(root, { "AGENTS.md": "x".repeat(6900) });
  assert.equal(lint(root, "--base", base).code, 0);
  write(root, { "AGENTS.md": "x".repeat(7100) });
  assert.equal(lint(root, "--base", base).code, 1);
});

test("存量违规不阻断，--all 会列出", () => {
  const { root, base } = repo({ "crates/a/x.rs": "", "docs/x.md": "见 `crates/a/gone.rs`。\n" });
  const r = lint(root, "--base", base);
  assert.equal(r.code, 0);
  assert.match(r.out, /存量 1 条/);
  assert.equal(lint(root, "--all").code, 1);
});

test("找不到基线时进入严格模式", () => {
  const { root } = repo({ "crates/a/x.rs": "", "docs/x.md": "见 `crates/a/gone.rs`。\n" });
  const r = lint(root, "--base", "0000000000000000000000000000000000000000");
  assert.equal(r.code, 1);
  assert.match(r.out, /严格模式检查/);
});

test("项目 skill 缺少按需加载标记会失败", () => {
  const ok = "---\nname: s\ndescription: d\ndisable-model-invocation: true\n---\n正文\n";
  const { root, base } = repo({ ".agents/skills/s/SKILL.md": ok });
  assert.equal(lint(root, "--base", base).code, 0);
  write(root, { ".agents/skills/t/SKILL.md": "---\nname: t\ndescription: d\n---\n正文\n" });
  const r = lint(root, "--base", base);
  assert.equal(r.code, 1);
  assert.match(r.out, /\.agents\/skills\/t\/SKILL\.md .*disable-model-invocation: true/);
});

test("CHANGELOG 和 docs/archive 描述历史，不检查", () => {
  const { root, base } = repo({ "crates/a/x.rs": "" });
  write(root, {
    "CHANGELOG.md": "移除了 `crates/a/old.rs`。\n",
    "docs/archive/old.md": "旧设计 `crates/a/old.rs`。\n",
  });
  assert.equal(lint(root, "--base", base).code, 0);
});

test("第三方托管的 skill（impeccable 与 skills-lock.json 锁定项）豁免检查，自研 skill 仍严格检查", () => {
  const { root, base } = repo({ ".github/ci.yml": "" });
  write(root, {
    "skills-lock.json": JSON.stringify({ version: 2, skills: { animate: { source: "emilkowalski/skills" } } }),
    ".agents/skills/impeccable/SKILL.md": "---\nname: impeccable\ndescription: d\n---\n",
    ".agents/skills/impeccable/reference/hooks.md": "见 `.github/hooks/impeccable.json`。\n",
    ".agents/skills/animate/SKILL.md": "---\nname: animate\ndescription: d\n---\n",
  });
  assert.equal(lint(root, "--base", base).code, 0);
  write(root, {
    ".agents/skills/custom/SKILL.md": "---\nname: custom\ndescription: d\n---\n",
  });
  const r = lint(root, "--base", base);
  assert.equal(r.code, 1);
  assert.match(r.out, /\.agents\/skills\/custom\/SKILL\.md .*disable-model-invocation: true/);
});

test("嵌套 AGENTS.md 计入常驻上下文上限，超限失败且增量模式阻断体积增长", () => {
  const { root, base } = repo({ "AGENTS.md": "a".repeat(5000) });
  assert.equal(lint(root, "--base", base).code, 0);
  write(root, { "crates/zenpie-desktop/AGENTS.md": "b".repeat(1500) });
  const red = lint(root, "--base", base);
  assert.equal(red.code, 1);
  assert.match(red.out, /crates\/zenpie-desktop\/AGENTS\.md 1500 B/);

  // 缩回到 6144 B 以内即转绿
  write(root, { "crates/zenpie-desktop/AGENTS.md": "b".repeat(1000) });
  assert.equal(lint(root, "--all").code, 0);

  // 基线已超限时：不变大或缩小通过，继续变大失败
  const over = repo({ "AGENTS.md": "a".repeat(5000), "crates/zenpie-desktop/AGENTS.md": "b".repeat(1500) });
  assert.equal(lint(over.root, "--base", over.base).code, 0);
  assert.equal(lint(over.root, "--all").code, 1);
  write(over.root, { "crates/zenpie-desktop/AGENTS.md": "b".repeat(1400) });
  assert.equal(lint(over.root, "--base", over.base).code, 0);
  write(over.root, { "crates/zenpie-desktop/AGENTS.md": "b".repeat(1600) });
  assert.equal(lint(over.root, "--base", over.base).code, 1);
});

test("skill-prompt-budget 统计所有未禁用自动调用的 skill（含第三方托管），超限失败且阻断增长", () => {
  const mkSkill = (name, desc, disable = false) =>
    `---\nname: ${name}\ndescription: ${desc}\n${disable ? "disable-model-invocation: true\n" : ""}---\n正文\n`;
  const { root, base } = repo({
    "skills-lock.json": JSON.stringify({ version: 2, skills: { animate: { source: "emilkowalski/skills" } } }),
    ".agents/skills/manual/SKILL.md": mkSkill("manual", "m".repeat(3000), true),
    ".agents/skills/animate/SKILL.md": mkSkill("animate", "a".repeat(1000), false),
  });
  // disable-model-invocation: true 不计入预算，仅 animate (~1031 B) 通过
  assert.equal(lint(root, "--all").code, 0);

  // 新增未禁用自动调用的第三方 skill（impeccable + 多行 description）导致总预算超过 2560 B -> 失败
  write(root, {
    ".agents/skills/impeccable/SKILL.md": `---\nname: impeccable\ndescription: >\n  ${"i".repeat(1600)}\n---\n正文\n`,
  });
  const red = lint(root, "--base", base);
  assert.equal(red.code, 1);
  assert.match(red.out, /自动注入 skill 提示词预算 .*超过上限 2560 B/);

  // 补齐 disable-model-invocation: true 后转绿
  write(root, { ".agents/skills/impeccable/SKILL.md": mkSkill("impeccable", "i".repeat(1600), true) });
  assert.equal(lint(root, "--all").code, 0);

  // 存量超标：不增长放行，增长阻断
  const over = repo({
    "skills-lock.json": JSON.stringify({ version: 2, skills: { animate: { source: "emilkowalski/skills" } } }),
    ".agents/skills/animate/SKILL.md": mkSkill("animate", "a".repeat(2800), false),
  });
  assert.equal(lint(over.root, "--base", over.base).code, 0);
  assert.equal(lint(over.root, "--all").code, 1);
  write(over.root, { ".agents/skills/animate/SKILL.md": mkSkill("animate", "a".repeat(2700), false) });
  assert.equal(lint(over.root, "--base", over.base).code, 0);
  write(over.root, { ".agents/skills/animate/SKILL.md": mkSkill("animate", "a".repeat(2900), false) });
  assert.equal(lint(over.root, "--base", over.base).code, 1);
});

test("gpui-kit-version-parity 校验 desktop-ui-workflow.md 与根 Cargo.toml 版本一致", () => {
  const { root, base } = repo({
    "Cargo.toml": '[workspace.dependencies]\ngpui-kit = "=0.13.0"\n',
    "docs/guides/desktop-ui-workflow.md":
      "1. `gpui-kit`（当前锁定 `0.13.0`），配合 `impeccable@4.13.2` 与 `gpui-pre 0.3.16`。\n",
  });
  assert.equal(lint(root, "--all").code, 0);

  // 文档版本漂移 -> 失败
  write(root, {
    "docs/guides/desktop-ui-workflow.md": "1. `gpui-kit`（当前锁定 `0.12.0`）。\n",
  });
  const redDoc = lint(root, "--base", base);
  assert.equal(redDoc.code, 1);
  assert.match(redDoc.out, /docs\/guides\/desktop-ui-workflow\.md:1 .*0\.12\.0.*0\.13\.0/);

  // 移除手写版本或同步回 0.13.0 -> 通过
  write(root, { "docs/guides/desktop-ui-workflow.md": "1. 见根目录 Cargo.toml。\n" });
  assert.equal(lint(root, "--all").code, 0);

  // Cargo.toml 升级而文档未同步 -> 失败
  write(root, {
    "Cargo.toml": '[workspace.dependencies]\ngpui-kit = "=0.14.0"\n',
    "docs/guides/desktop-ui-workflow.md": "1. `gpui-kit`（当前锁定 `0.13.0`）。\n",
  });
  const redCargo = lint(root, "--base", base);
  assert.equal(redCargo.code, 1);
  assert.match(redCargo.out, /0\.13\.0.*0\.14\.0/);

  // 删除文档 -> 通过
  rmSync(join(root, "docs/guides/desktop-ui-workflow.md"));
  assert.equal(lint(root, "--all").code, 0);
});

test("no-web-cursor-in-design-meta 拦截 .impeccable/design.json 中的 cursor: pointer 并在清理或删除后通过", () => {
  const { root, base } = repo({
    ".impeccable/design.json": '{"css": ".btn { height: 28px; }"}\n',
  });
  assert.equal(lint(root, "--all").code, 0);

  write(root, {
    ".impeccable/design.json": '{\n  "a": ".btn { cursor: pointer; }",\n  "b": ".row { cursor:pointer; }"\n}\n',
  });
  const red = lint(root, "--base", base);
  assert.equal(red.code, 1);
  assert.match(red.out, /\.impeccable\/design\.json 存在 2 处 Web 风格 `cursor: pointer`/);

  // 删除 .impeccable/design.json 后通过
  rmSync(join(root, ".impeccable/design.json"));
  assert.equal(lint(root, "--all").code, 0);

  // 存量命中：不变多放行，增加命中数阻断
  const over = repo({
    ".impeccable/design.json": '{\n  "a": "cursor: pointer;"\n}\n',
  });
  assert.equal(lint(over.root, "--base", over.base).code, 0);
  assert.equal(lint(over.root, "--all").code, 1);
  write(over.root, {
    ".impeccable/design.json": '{\n  "a": "cursor: pointer;",\n  "b": "cursor: pointer;"\n}\n',
  });
  assert.equal(lint(over.root, "--base", over.base).code, 1);
});

test("Agent 指令面的独立反引号 zenpie-* crate 名会校验工作区成员，合法非 crate 标识符与架构文档豁免", () => {
  const { root, base } = repo({
    "crates/zenpie-api/Cargo.toml": '[package]\nname = "zenpie-api"\n',
    "crates/zenpie-desktop/Cargo.toml": '[package]\nname = "zenpie-desktop"\n',
    "crates/zenpie-desktop/AGENTS.md": "仅依赖 `zenpie-api`，外仓为 `zenpie-plugins`，远期扩展 `zenpie-abi-sabi`。\n",
    "docs/architecture/01-architecture.md": "历史架构图提及 `zenpie-edit`。\n",
  });
  assert.equal(lint(root, "--all").code, 0);

  write(root, {
    "crates/zenpie-desktop/AGENTS.md": "依赖已删除的 `zenpie-client`。\n",
    "DESIGN.md": "错误引用 `zenpie-ghost`。\n",
  });
  const red = lint(root, "--base", base);
  assert.equal(red.code, 1);
  assert.match(red.out, /crates\/zenpie-desktop\/AGENTS\.md:1 .*zenpie-client/);
  assert.match(red.out, /DESIGN\.md:1 .*zenpie-ghost/);

  write(root, {
    "crates/zenpie-desktop/AGENTS.md": "依赖现有的 `zenpie-api`。\n",
    "DESIGN.md": "引用现有的 `zenpie-desktop`。\n",
  });
  assert.equal(lint(root, "--all").code, 0);
});

test("Agent 指令面的 fenced bash/sh/shell/console 代码块中的 cargo -p 会校验工作区 crate", () => {
  const { root, base } = repo({
    "crates/zenpie/Cargo.toml": '[package]\nname = "zenpie"\n',
    "crates/zenpie-desktop/Cargo.toml": '[package]\nname = "zenpie-desktop"\n',
    "docs/guides/desktop-ui-workflow.md": [
      "```bash",
      "# cargo run -p ghost-in-comment",
      "RUSTFLAGS=-Dwarnings cargo test --locked -p zenpie-desktop",
      "cargo tree -p keyring",
      "cargo run -p zenpie -- -p 8080",
      "```",
      "```rust",
      "// cargo run -p ignored-in-rust-fence",
      "```",
      "",
    ].join("\n"),
    "docs/architecture/06-e2e-testing.md": "```bash\ncargo build -p zenpied\n```\n",
  });
  assert.equal(lint(root, "--all").code, 0);

  write(root, {
    "docs/guides/desktop-ui-workflow.md": [
      "```bash",
      "cargo run --locked -p desktop --bin zenpie-desktop",
      "```",
      "```console",
      "$ cargo test -p zenpie-desktop && cargo build -p zenpied",
      "```",
      "```sh",
      "cargo check \\",
      "  --package deleted-crate",
      "```",
      "",
    ].join("\n"),
    ".agents/skills/local/SKILL.md": [
      "---",
      "name: local",
      "description: d",
      "disable-model-invocation: true",
      "---",
      "```bash",
      "cargo test -p ghost-skill-crate",
      "```",
      "",
    ].join("\n"),
  });
  const red = lint(root, "--base", base);
  assert.equal(red.code, 1);
  assert.match(red.out, /docs\/guides\/desktop-ui-workflow\.md:2 .*desktop/);
  assert.match(red.out, /docs\/guides\/desktop-ui-workflow\.md:5 .*zenpied/);
  assert.match(red.out, /docs\/guides\/desktop-ui-workflow\.md:8 .*deleted-crate/);
  assert.match(red.out, /\.agents\/skills\/local\/SKILL\.md:7 .*ghost-skill-crate/);

  write(root, {
    "docs/guides/desktop-ui-workflow.md": "```shell\ncargo run --locked -p zenpie -- --gui\n```\n",
    ".agents/skills/local/SKILL.md":
      "---\nname: local\ndescription: d\ndisable-model-invocation: true\n---\n```bash\ncargo test -p zenpie-desktop\n```\n",
  });
  assert.equal(lint(root, "--all").code, 0);
});

test("sync-icons assertMonochromeSanitized 要求根 <svg> 显式声明 width=24 和 height=24", () => {
  const valid = '<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M0 0h24v24H0z"/></svg>';
  assert.doesNotThrow(() => assertMonochromeSanitized(valid, "ok.svg"));

  assert.throws(
    () =>
      assertMonochromeSanitized(
        '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="24" viewBox="0 0 24 24" fill="currentColor"><rect width="24" height="24"/></svg>',
        "bad-w.svg",
      ),
    /width="24"/,
  );
  assert.throws(
    () =>
      assertMonochromeSanitized(
        '<svg xmlns="http://www.w3.org/2000/svg" width="24" viewBox="0 0 24 24" fill="currentColor"><path d="M0 0"/></svg>',
        "missing-h.svg",
      ),
    /height="24"/,
  );
});
