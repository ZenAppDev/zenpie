#!/usr/bin/env node
// context-lint：守住 agent 上下文的结构不变量。
//
// 默认只拦截本次改动新增的违规：分别在基线提交和当前工作区上跑同一组检查，取差集。
// 存量违规只报告数量，不阻断，也不需要任何手写豁免清单。`--all` 列出全部存量。
//
// 用法：
//   node scripts/context-lint.mjs                 基线取 merge-base(HEAD, origin/main)
//   node scripts/context-lint.mjs --base <sha>    指定基线（CI 传 PR base 或 push before）
//   node scripts/context-lint.mjs --all           列出全部违规，有违规即失败
// 找不到基线时按严格模式处理：所有违规都阻断。

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { posix } from "node:path";

// 常驻上下文 = 根目录 AGENTS.md / CLAUDE.md + 所有嵌套 **/AGENTS.md + 它们 @ 引入的文件。
// docstrata 生成的 ADR 清单最多内联 agentsInlineMax 条，超出后它自动改成按路径列出。
const ALWAYS_ON_ENTRIES = ["AGENTS.md", "CLAUDE.md"];
const ALWAYS_ON_MAX_BYTES = 6144;
// 未声明 disable-model-invocation: true 的所有 .agents/skills/*/SKILL.md（含第三方托管 skill）
// 都会把 path + description 注入每轮对话的 <skills> 提示词，总预算不得超过此上限。
const SKILL_PROMPT_MAX_BYTES = 2560;
const AGENTS_SKILL_FILE = /^\.agents\/skills\/[^/]+\/SKILL\.md$/;
const DESKTOP_WORKFLOW_DOC = "docs/guides/desktop-ui-workflow.md";
const DESIGN_META_FILE = ".impeccable/design.json";
// 非工作区 crate 的合法 `zenpie-*` 标识符：官方插件外仓名、ADR-0006 远期扩展名示例。
const NON_CRATE_ZENPIE_IDS = new Set(["zenpie-plugins", "zenpie-abi-sabi"]);
const SHELL_BLOCK_LANGS = new Set(["bash", "sh", "shell", "console"]);
const CARGO_WORKSPACE_CMD = /^cargo\s+(?:\+\S+\s+)?(?:build|check|test|run|clippy|bench|doc|package|publish)\b/;
// 文档代码块与源码连续这么多行（去掉空行和纯标点行）一致，就算抄源码。
const COPY_MIN_LINES = 8;
// 历史类文件按定义描述过去的状态，不检查。
const HISTORY = [/^CHANGELOG\.md$/, /^docs\/archive\//];
// 由外部 CLI（`npx impeccable install` 或 `skills-lock.json` 锁定的 `npx skills add`）同步到仓库的第三方 skill，不改上游正文。
const BUILTIN_VENDORED_SKILLS = new Set(["impeccable"]);
const SOURCE_FILE = /\.(rs|wit|toml|json|ts|mjs|js|py|sh|ps1|ya?ml)$/;
const SKILL_FILE = /^\.[^/]+\/skills\/[^/]+\/SKILL\.md$/;
const SKILL_PATH = /^\.[^/]+\/skills\/([^/]+)\//;

function git(args, opts = {}) {
  return execFileSync("git", args, { encoding: "utf8", maxBuffer: 256 * 1024 * 1024, ...opts });
}

function tryGit(args) {
  try {
    return git(args, { stdio: ["ignore", "pipe", "ignore"] }).trim();
  } catch {
    return null;
  }
}

// ---------- 快照：同一组检查既能跑在工作区，也能跑在任意提交上 ----------

function workingSnapshot() {
  const files = git(["ls-files", "--cached", "--others", "--exclude-standard", "-z"])
    .split("\0")
    .filter((f) => f && existsSync(f));
  return makeSnapshot(files, (f) => readFileSync(f, "utf8"));
}

function commitSnapshot(sha) {
  const files = git(["ls-tree", "-r", "--name-only", "-z", sha]).split("\0").filter(Boolean);
  return makeSnapshot(files, (f) => git(["show", `${sha}:${f}`]));
}

function makeSnapshot(fileList, readRaw) {
  const files = new Set(fileList);
  const dirs = new Set();
  for (const f of files) {
    const parts = f.split("/");
    for (let i = 1; i < parts.length; i++) dirs.add(parts.slice(0, i).join("/"));
  }
  const cache = new Map();
  const read = (f) => {
    if (!files.has(f)) return null;
    if (!cache.has(f)) cache.set(f, readRaw(f));
    return cache.get(f);
  };
  return { files, dirs, read };
}

// ---------- Markdown 解析 ----------

function vendoredSkillsOf(snap) {
  const names = new Set(BUILTIN_VENDORED_SKILLS);
  const raw = snap.read("skills-lock.json");
  if (raw !== null) {
    try {
      const parsed = JSON.parse(raw);
      for (const name of Object.keys(parsed?.skills ?? {})) names.add(name);
    } catch {
      // 忽略损坏的锁文件，按默认集合继续检查
    }
  }
  return names;
}

function isVendoredSkill(f, vendored) {
  const m = f.match(SKILL_PATH);
  return m !== null && vendored.has(m[1]);
}

function isDoc(f, vendored) {
  return f.endsWith(".md") && !HISTORY.some((re) => re.test(f)) && !isVendoredSkill(f, vendored);
}

// Agent 指令与桌面端 UI 协作面：用于执行更严格的独立 crate 名与 fenced shell `cargo -p` 校验，
// 避免在未触碰维护者负责的 docs/architecture/ 或历史发布文档时产生误阻断。
function isAgentInstructionDoc(f, vendored) {
  if (!isDoc(f, vendored)) return false;
  return (
    f === "AGENTS.md" ||
    f === "CLAUDE.md" ||
    f.endsWith("/AGENTS.md") ||
    f === "DESIGN.md" ||
    f === DESKTOP_WORKFLOW_DOC ||
    SKILL_PATH.test(f)
  );
}

// 返回 { blocks: [{ line, lang, lines }], prose: [{ line, text }] }，line 从 1 开始。
function parseMarkdown(text) {
  const blocks = [];
  const prose = [];
  let fence = null;
  let current = null;
  text.split("\n").forEach((raw, i) => {
    const m = raw.match(/^\s*(`{3,}|~{3,})(.*)$/);
    if (fence) {
      if (m && m[1][0] === fence[0] && m[1].length >= fence.length && m[2].trim() === "") {
        blocks.push(current);
        fence = null;
      } else {
        current.lines.push(raw);
      }
    } else if (m) {
      fence = m[1];
      current = { line: i + 1, lang: m[2].trim().split(/\s+/)[0].toLowerCase(), lines: [] };
    } else {
      prose.push({ line: i + 1, text: raw });
    }
  });
  return { blocks, prose };
}

function normalizeCode(lines) {
  return lines.map((l) => l.trim().replace(/\s+/g, " ")).filter((l) => /[\p{L}\p{N}]/u.test(l));
}

function sha1(s) {
  return createHash("sha1").update(s).digest("base64url").slice(0, 16);
}

// ---------- 检查 ----------

function checkAlwaysOn(snap, vendored) {
  const seen = new Map();
  const visit = (f) => {
    if (seen.has(f)) return;
    const text = snap.read(f);
    if (text === null) return;
    seen.set(f, Buffer.byteLength(text));
    const dir = posix.dirname(f);
    for (const m of text.matchAll(/^@(\S+)\s*$/gm)) {
      const raw = m[1].replace(/^\.\//, "");
      if (snap.files.has(raw) || dir === ".") {
        visit(raw);
      } else {
        const rel = posix.normalize(`${dir}/${raw}`);
        if (!rel.startsWith("..")) visit(rel);
      }
    }
  };
  ALWAYS_ON_ENTRIES.forEach(visit);
  const nestedAgents = [...snap.files]
    .filter((f) => f.endsWith("/AGENTS.md") && !HISTORY.some((re) => re.test(f)) && !isVendoredSkill(f, vendored))
    .sort();
  nestedAgents.forEach(visit);
  const total = [...seen.values()].reduce((a, b) => a + b, 0);
  if (total <= ALWAYS_ON_MAX_BYTES) return [];
  const parts = [...seen].map(([f, b]) => `${f} ${b} B`).join("，");
  return [
    {
      key: "always-on",
      size: total,
      message:
        `常驻上下文 ${total} B，超过上限 ${ALWAYS_ON_MAX_BYTES} B（${parts}）。` +
        "把只在特定任务用到的内容移到 .agents/skills/ 下的按需 skill 或 docs/，AGENTS.md 只留链接；" +
        "超出部分来自 docstrata 生成的 ADR 清单时，调低 .docstrata/config.json 的 agentsInlineMax。",
    },
  ];
}

function extractFrontmatterDescription(body) {
  const lines = body.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const m = lines[i].match(/^description:\s*(.*)$/);
    if (!m) continue;
    const first = m[1].trim();
    if (/^[|>][-+]?$/.test(first) || first === "") {
      const parts = [];
      for (let j = i + 1; j < lines.length; j++) {
        if (/^[ \t]+/.test(lines[j])) parts.push(lines[j].trim());
        else if (lines[j].trim() === "") parts.push("");
        else break;
      }
      return parts.join(" ").trim();
    }
    const parts = [first];
    for (let j = i + 1; j < lines.length; j++) {
      if (/^[ \t]+/.test(lines[j])) parts.push(lines[j].trim());
      else break;
    }
    let desc = parts.join(" ").trim();
    if ((desc.startsWith('"') && desc.endsWith('"')) || (desc.startsWith("'") && desc.endsWith("'"))) {
      desc = desc.slice(1, -1);
    }
    return desc;
  }
  return "";
}

function checkSkillPromptBudget(snap) {
  const entries = [];
  for (const file of [...snap.files].sort()) {
    if (!AGENTS_SKILL_FILE.test(file)) continue;
    const text = snap.read(file);
    const fm = text.match(/^---\r?\n([\s\S]*?)\r?\n---/);
    const body = fm ? fm[1] : "";
    if (/^disable-model-invocation:\s*true\s*$/m.test(body)) continue;
    const desc = extractFrontmatterDescription(body);
    entries.push({ file, bytes: Buffer.byteLength(file) + Buffer.byteLength(desc) });
  }
  const total = entries.reduce((sum, e) => sum + e.bytes, 0);
  if (total <= SKILL_PROMPT_MAX_BYTES) return [];
  const top = [...entries]
    .sort((a, b) => b.bytes - a.bytes || a.file.localeCompare(b.file))
    .slice(0, 5)
    .map(({ file, bytes }) => `${file} ${bytes} B`)
    .join("，");
  const more = entries.length > 5 ? ` 等 ${entries.length} 个` : "";
  return [
    {
      key: "skill-prompt-budget",
      size: total,
      message:
        `自动注入 skill 提示词预算 ${total} B（${entries.length} 个 skill），超过上限 ${SKILL_PROMPT_MAX_BYTES} B（${top}${more}）。` +
        "移除无关第三方 skill 或为其补齐 disable-model-invocation: true，缩减常驻 <skills> 提示词开销。",
    },
  ];
}

function checkGpuiKitVersionParity(snap) {
  const doc = snap.read(DESKTOP_WORKFLOW_DOC);
  const cargo = snap.read("Cargo.toml");
  if (doc === null || cargo === null) return [];
  const cargoMatch =
    cargo.match(/^\s*gpui-kit\s*=\s*"=?(\d+\.\d+\.\d+)"/m) ??
    cargo.match(/^\s*gpui-kit\s*=\s*\{[^}]*\bversion\s*=\s*"=?(\d+\.\d+\.\d+)"/m);
  if (!cargoMatch) return [];
  const expected = cargoMatch[1];
  const out = [];
  const re = /\bgpui-kit(?!-[a-z0-9])\b([^\n。；;|]{0,40}?)\b(?:v|=)?(\d+\.\d+\.\d+)\b/g;
  for (const { line, text } of parseMarkdown(doc).prose) {
    for (const m of text.matchAll(re)) {
      const gap = m[1];
      const found = m[2];
      // 若版本号紧跟在另一个包名之后（如 impeccable@4.13.2、gpui-pre 0.3.16），则不属于 gpui-kit 版本。
      if (/(?<!gpui-kit)@\s*$/.test(gap) || /\b(?!gpui-kit\b)[a-z][a-z0-9]*-[a-z0-9-]+\s*[`"'(=]*$/i.test(gap)) {
        continue;
      }
      if (found !== expected) {
        out.push({
          key: `gpui-kit-version-parity|${DESKTOP_WORKFLOW_DOC}|${found}`,
          message:
            `${DESKTOP_WORKFLOW_DOC}:${line} 记载的 gpui-kit 版本 \`${found}\` 与根目录 Cargo.toml 中的 \`${expected}\` 不一致。` +
            "更新文档版本号或移除手写版本，直接以 Cargo.toml 为准。",
        });
      }
    }
  }
  return out;
}

function checkNoWebCursorInDesignMeta(snap) {
  const text = snap.read(DESIGN_META_FILE);
  if (text === null) return [];
  let count = 0;
  const hitLines = [];
  text.split("\n").forEach((raw, i) => {
    const hits = raw.match(/cursor:\s*pointer/gi);
    if (hits) {
      count += hits.length;
      hitLines.push(i + 1);
    }
  });
  if (count === 0) return [];
  const lineList =
    hitLines.length <= 5 ? `第 ${hitLines.join(", ")} 行` : `第 ${hitLines.slice(0, 5).join(", ")} 等 ${hitLines.length} 行`;
  return [
    {
      key: `no-web-cursor-in-design-meta|${DESIGN_META_FILE}`,
      size: count,
      message:
        `${DESIGN_META_FILE} 存在 ${count} 处 Web 风格 \`cursor: pointer\`（${lineList}），与原生桌面默认箭头光标规范冲突。` +
        "移除其中的 cursor: pointer 或删除过时的 .impeccable/design.json。",
    },
  ];
}

function packageScripts(snap) {
  const text = snap.read("package.json");
  if (text === null) return new Set();
  return new Set(Object.keys(JSON.parse(text).scripts ?? {}));
}

function cargoPackages(snap) {
  const names = new Set();
  for (const f of snap.files) {
    if (!/(^|\/)Cargo\.toml$/.test(f)) continue;
    const m = snap.read(f).match(/^\[package\][^[]*?^\s*name\s*=\s*"([^"]+)"/ms);
    if (m) names.add(m[1]);
  }
  return names;
}

// `tools/list` 这类协议方法名、`docs/foo` 这类分支名示例也带斜杠。只把明显是路径的写法当路径：
// 末段有扩展名、以 / 结尾、带通配符，或至少三段。
function looksLikePath(p) {
  const segments = p.replace(/\/+$/, "").split("/");
  return /\.\w+$/.test(segments.at(-1)) || p.endsWith("/") || /[*?[]/.test(p) || segments.length >= 3;
}

// 提取工作区 cargo 子命令中的 -p/--package 参数；cargo tree 等依赖查询命令和 `--` 后的透传参数不计入。
function extractCargoWorkspacePackages(cmd) {
  if (!CARGO_WORKSPACE_CMD.test(cmd)) return [];
  const beforeArgs = cmd.replace(/\s+--(?:\s.*|$)/, "");
  return [...beforeArgs.matchAll(/(?:^|\s)(?:-p|--package)(?:\s+|=)([\w-]+)/g)].map((m) => m[1]);
}

function stripShellComment(line) {
  let quote = null;
  for (let i = 0; i < line.length; i++) {
    const ch = line[i];
    if (quote) {
      if (ch === "\\" && quote === '"') i++;
      else if (ch === quote) quote = null;
    } else if (ch === "'" || ch === '"') {
      quote = ch;
    } else if (ch === "#" && (i === 0 || /\s/.test(line[i - 1]))) {
      return line.slice(0, i);
    }
  }
  return line;
}

function joinShellLines(block) {
  const joined = [];
  let acc = "";
  let startLine = null;
  block.lines.forEach((raw, idx) => {
    const lineNo = block.line + 1 + idx;
    const part = raw.trimEnd();
    if (startLine === null) startLine = lineNo;
    if (part.endsWith("\\")) {
      acc += `${part.slice(0, -1)} `;
    } else {
      joined.push({ line: startLine, text: acc + part });
      acc = "";
      startLine = null;
    }
  });
  if (startLine !== null) joined.push({ line: startLine, text: acc });
  return joined;
}

function checkStaleRefs(snap, topDirs, vendored) {
  const scripts = packageScripts(snap);
  const crates = cargoPackages(snap);
  const pathExists = (p) => snap.files.has(p) || snap.dirs.has(p);
  const out = [];
  for (const file of snap.files) {
    if (!isDoc(file, vendored)) continue;
    const strictAgentSurface = isAgentInstructionDoc(file, vendored);
    const { prose, blocks } = parseMarkdown(snap.read(file));
    for (const { line, text } of prose) {
      for (const [, span] of text.matchAll(/`([^`]+)`/g)) {
        const token = span.trim();
        const report = (what, fix) =>
          out.push({
            key: `stale-ref|${file}|${token}`,
            message: `${file}:${line} 引用了不存在的${what}。${fix}`,
          });
        const npm = token.match(/^npm run ([\w:.-]+)/);
        if (npm) {
          if (!scripts.has(npm[1])) report(`脚本 \`${token}\``, "package.json 里没有这个脚本，改成现有脚本名。");
          continue;
        }
        // 只有这些子命令的 -p 必须是工作区成员；cargo tree 等命令的 -p 可以指依赖包。
        if (/^cargo\b/.test(token)) {
          for (const name of extractCargoWorkspacePackages(token)) {
            if (!crates.has(name)) report(` crate \`${name}\`（\`${token}\`）`, "工作区没有这个 crate，改成现有 crate 名。");
          }
          continue;
        }
        if (strictAgentSurface && /^zenpie-[a-z0-9-]+$/.test(token)) {
          if (!crates.has(token) && !NON_CRATE_ZENPIE_IDS.has(token)) {
            report(` crate \`${token}\``, "工作区没有这个 crate，改成现有 crate 名；若非 crate 名称请去掉反引号。");
          }
          continue;
        }
        if (/[\s<>{}$|]/.test(token) || !token.includes("/")) continue;
        let p = token.replace(/#.*$/, "").replace(/:\d+(-\d+)?$/, "").replace(/[.,;:)）]+$/, "");
        if (!topDirs.has(p.split("/")[0]) || !looksLikePath(p)) continue;
        const glob = p.search(/[*?[]/);
        if (glob !== -1) {
          const prefix = p.slice(0, glob);
          const hit = [...snap.files, ...snap.dirs].some((f) => f.startsWith(prefix));
          if (!hit) report(`路径 \`${token}\``, "通配符没有匹配到任何文件，改成现有路径。");
          continue;
        }
        p = p.replace(/\/+$/, "");
        if (p && !pathExists(p)) {
          report(`路径 \`${token}\``, "改成现有路径；引用的是还没实现的东西时，去掉反引号或改成 Issue 链接。");
        }
      }
    }
    if (!strictAgentSurface) continue;
    for (const block of blocks) {
      if (!SHELL_BLOCK_LANGS.has(block.lang)) continue;
      for (const { line, text } of joinShellLines(block)) {
        const cleaned = stripShellComment(text).trim();
        if (!cleaned) continue;
        for (const segment of cleaned.split(/(?:&&|\|\||[;|])/)) {
          const cmd = segment
            .trim()
            .replace(/^\$\s+/, "")
            .replace(/^(?:do|then|else)\s+/, "")
            .replace(/^(?:[A-Za-z_][A-Za-z0-9_]*=(?:"[^"]*"|'[^']*'|\S*)\s+)+/, "");
          if (!cmd.startsWith("cargo")) continue;
          for (const name of extractCargoWorkspacePackages(cmd)) {
            if (!crates.has(name)) {
              out.push({
                key: `stale-ref|${file}|cargo-p:${name}`,
                message: `${file}:${line} 的 shell 代码块引用了不存在的 crate \`${name}\`（\`${cmd}\`）。工作区没有这个 crate，改成现有 crate 名。`,
              });
            }
          }
        }
      }
    }
  }
  return out;
}

// 源码索引只从当前工作区建立：比较基线时，问题是“本次改动有没有新增抄写的代码块”。
function buildSourceIndex(snap) {
  const index = new Map();
  for (const f of snap.files) {
    if (!SOURCE_FILE.test(f) || /(^|\/)[\w.-]*lock[\w.-]*$/i.test(f)) continue;
    const lines = normalizeCode(snap.read(f).split("\n"));
    for (let i = 0; i + COPY_MIN_LINES <= lines.length; i++) {
      const h = sha1(lines.slice(i, i + COPY_MIN_LINES).join("\n"));
      if (!index.has(h)) index.set(h, f);
    }
  }
  return index;
}

function checkCodeCopy(snap, sourceIndex, vendored) {
  const out = [];
  for (const file of snap.files) {
    if (!isDoc(file, vendored)) continue;
    for (const block of parseMarkdown(snap.read(file)).blocks) {
      const lines = normalizeCode(block.lines);
      for (let i = 0; i + COPY_MIN_LINES <= lines.length; i++) {
        const src = sourceIndex.get(sha1(lines.slice(i, i + COPY_MIN_LINES).join("\n")));
        if (!src) continue;
        out.push({
          key: `code-copy|${file}|${sha1(lines.join("\n"))}`,
          message:
            `${file}:${block.line} 的代码块与 \`${src}\` 有 ${COPY_MIN_LINES} 行以上一致。` +
            "删掉代码块，改成链接到源文件；需要说明语义时写不变量，不要贴实现。",
        });
        break;
      }
    }
  }
  return out;
}

function checkSkills(snap, vendored) {
  const out = [];
  for (const file of snap.files) {
    if (!SKILL_FILE.test(file) || isVendoredSkill(file, vendored)) continue;
    const fm = snap.read(file).match(/^---\n([\s\S]*?)\n---/);
    const body = fm ? fm[1] : "";
    const required = [
      ["name", /^name:\s*\S/m],
      ["description", /^description:\s*\S/m],
      ["disable-model-invocation: true", /^disable-model-invocation:\s*true\s*$/m],
    ];
    for (const [field, re] of required) {
      if (re.test(body)) continue;
      out.push({
        key: `skill|${file}|${field}`,
        message:
          `${file} 的 frontmatter 缺少 \`${field}\`。` +
          "项目 skill 必须带 name、description 和 disable-model-invocation: true，只在显式调用时加载，不进常驻上下文。",
      });
    }
  }
  return out;
}

function runChecks(snap, ctx) {
  const vendored = vendoredSkillsOf(snap);
  return [
    ...checkAlwaysOn(snap, vendored),
    ...checkSkillPromptBudget(snap),
    ...checkGpuiKitVersionParity(snap),
    ...checkNoWebCursorInDesignMeta(snap),
    ...checkStaleRefs(snap, ctx.topDirs, vendored),
    ...checkCodeCopy(snap, ctx.sourceIndex, vendored),
    ...checkSkills(snap, vendored),
  ];
}

// ---------- 入口 ----------

function resolveBase(argv) {
  const i = argv.indexOf("--base");
  const explicit = i !== -1 ? argv[i + 1] : process.env.CONTEXT_LINT_BASE;
  const candidate = explicit || tryGit(["merge-base", "HEAD", "origin/main"]);
  if (!candidate || /^0+$/.test(candidate)) return null;
  return tryGit(["rev-parse", "--verify", "--quiet", `${candidate}^{commit}`]);
}

// 只把顶层目录开头的反引号内容当仓库路径。取多个快照的并集，整个顶层目录被删时引用也会失效。
function topDirsOf(...snaps) {
  return new Set(snaps.flatMap((s) => [...s.dirs].filter((d) => !d.includes("/"))));
}

function main(argv) {
  const head = workingSnapshot();
  const sourceIndex = buildSourceIndex(head);

  if (argv.includes("--all")) {
    const committed = tryGit(["rev-parse", "--verify", "--quiet", "HEAD"]);
    const snaps = committed ? [head, commitSnapshot(committed)] : [head];
    const current = runChecks(head, { sourceIndex, topDirs: topDirsOf(...snaps) });
    for (const v of current) console.error(`✗ ${v.message}`);
    console.log(`context-lint --all：${current.length} 条违规。`);
    return current.length ? 1 : 0;
  }

  const base = resolveBase(argv);
  const baseSnap = base ? commitSnapshot(base) : null;
  const ctx = { sourceIndex, topDirs: topDirsOf(head, ...(baseSnap ? [baseSnap] : [])) };
  const current = runChecks(head, ctx);
  let blocking = current;
  if (baseSnap) {
    const before = new Map(runChecks(baseSnap, ctx).map((v) => [v.key, v]));
    // 体积类违规按大小比较：已超标的文件只要没变大就不阻断。
    blocking = current.filter((v) => {
      const old = before.get(v.key);
      return !old || (v.size !== undefined && v.size > old.size);
    });
  }

  for (const v of blocking) console.error(`✗ ${v.message}`);
  const mode = base ? `基线 ${base.slice(0, 7)}` : "未找到基线，按严格模式检查";
  const existing = current.length - blocking.length;
  console.log(
    `context-lint（${mode}）：新增 ${blocking.length} 条违规，存量 ${existing} 条` +
      (existing ? "（`npm run context:lint -- --all` 查看）。" : "。"),
  );
  return blocking.length ? 1 : 0;
}

process.exitCode = main(process.argv.slice(2));
