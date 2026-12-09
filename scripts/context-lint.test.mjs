// context-lint 的行为测试：每条规则都要在真实违规上失败，在合规写法和存量违规上通过。
// 运行：node --test scripts/
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";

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
