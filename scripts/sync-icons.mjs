#!/usr/bin/env node
// sync-icons.mjs：零手绘三层图标体系的 Tier 1A + Tier 1B 同步脚本。
//
// 从锁定版本的 npm 包拉取白名单品牌 SVG，归一化为单色 `currentColor`（24×24，显式 viewBox），
// 写入 `crates/zenpie-desktop/assets/icons/` 并同步许可文本，同时清理不在白名单中的手绘 SVG。
//
// 用法：
//   node scripts/sync-icons.mjs           拉取并同步全部白名单品牌 SVG 与许可文本
//   node scripts/sync-icons.mjs --check   校验工作区图标清单与归一化约束（不联网）

import { execFileSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(__dirname, "..");
const ICONS_DIR = join(REPO_ROOT, "crates/zenpie-desktop/assets/icons");

// 锁定上游精确版本，保证同步结果可复现
const LOBEHUB_VERSION = "1.107.0";
const SIMPLE_ICONS_VERSION = "16.40.0";
const LOBEHUB_PKG = `@lobehub/icons-static-svg@${LOBEHUB_VERSION}`;
const SIMPLE_ICONS_PKG = `simple-icons@${SIMPLE_ICONS_VERSION}`;

// 项目自持图标（ZenPie 品牌标真源 assets/brand/，ADR-0008；以及官方内置插件专属图标）
const PROJECT_OWNED_SVGS = new Set([
  "zenpie-mark.svg",
  "router-core.svg",
  "provider-std.svg",
]);

// Tier 1C：未收录于 LobeHub / Simple Icons 的官方项目矢量标（归一化为 24×24 单色 currentColor）
const VENDOR_OFFICIAL_SVGS = new Set([
  "omp.svg", // can1357/oh-my-pi assets/icon.svg
  "opendesign.svg", // Open Design Cloud 官方矢量标
]);

// Tier 1A：AI 品牌与生态图标（@lobehub/icons-static-svg，MIT）
// 格式：[输出文件名, 上游 icons/<slug>.svg 中的 slug]
const LOBEHUB_ALLOWLIST = [
  // Agents
  ["claude-code.svg", "claudecode"],
  ["opencode.svg", "opencode"],
  ["codex.svg", "codex"],
  ["cursor.svg", "cursor"],
  ["windsurf.svg", "windsurf"],
  ["gemini-cli.svg", "geminicli"],
  ["pi.svg", "pi"],
  // Model Providers
  ["anthropic.svg", "anthropic"],
  ["openai.svg", "openai"],
  ["copilot.svg", "githubcopilot"],
  ["deepseek.svg", "deepseek"],
  ["minimax.svg", "minimax"],
  ["mimo.svg", "xiaomimimo"],
  ["google.svg", "google"],
  ["gemini.svg", "gemini"],
  ["openrouter.svg", "openrouter"],
  ["zenmux.svg", "zenmux"],
  ["qwen.svg", "qwen"],
  ["kimi.svg", "kimi"],
  ["zhipu.svg", "zhipu"],
  ["ollama.svg", "ollama"],
  ["siliconflow.svg", "siliconcloud"],
  ["stepfun.svg", "stepfun"],
  ["vercel.svg", "vercel"],
  ["volcengine.svg", "volcengine"],
  ["xai.svg", "xai"],
  ["mistral.svg", "mistral"],
  ["groq.svg", "groq"],
  // Capabilities / MCP / Search
  ["mcp.svg", "mcp"],
  ["github.svg", "github"],
  ["tavily.svg", "tavily"],
  ["exa.svg", "exa"],
  ["perplexity.svg", "perplexity"],
  ["brave.svg", "brave"],
  ["notion.svg", "notion"],
  ["figma.svg", "figma"],
  ["firecrawl.svg", "firecrawl"],
];

// Tier 1B：非 AI 开发工具品牌（simple-icons，CC0-1.0）
// 格式：[输出文件名, 上游 icons/<slug>.svg 中的 slug]
const SIMPLE_ICONS_ALLOWLIST = [
  ["zed.svg", "zedindustries"],
  ["linear.svg", "linear"],
  ["sentry.svg", "sentry"],
  ["postgres.svg", "postgresql"],
  // Context7 由 Upstash 维护，采用官方 Upstash 标识而非手绘图标
  ["context7.svg", "upstash"],
];

const LOBEHUB_LICENSE_TEXT = `MIT License

Copyright (c) 2023 LobeHub
Source: ${LOBEHUB_PKG} (https://icons.lobehub.com/)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
`;

function extractAttr(attrs, name) {
  const re = new RegExp(`\\b${name}\\s*=\\s*"([^"]+)"`, "i");
  const match = attrs.match(re);
  return match ? match[1] : null;
}

export function assertMonochromeSanitized(svg, label) {
  const trimmed = svg.trim();
  const rootMatch = trimmed.match(/^<svg\b([^>]*)>[\s\S]*<\/svg>$/i);
  if (!rootMatch) {
    throw new Error(`${label}: 不是合法的完整 SVG 根元素`);
  }
  const rootAttrs = rootMatch[1];
  if (extractAttr(rootAttrs, "width") !== "24") {
    throw new Error(`${label}: 根 <svg> 缺少显式 width="24"`);
  }
  if (extractAttr(rootAttrs, "height") !== "24") {
    throw new Error(`${label}: 根 <svg> 缺少显式 height="24"`);
  }
  if (!trimmed.includes('viewBox="')) {
    throw new Error(`${label}: 缺少显式 viewBox`);
  }
  if (!trimmed.includes("currentColor")) {
    throw new Error(`${label}: 缺少 currentColor`);
  }
  if (/#[0-9a-fA-F]{3,8}\b/.test(trimmed)) {
    throw new Error(`${label}: 检测到硬编码 hex 色值`);
  }
  if (/<style\b/i.test(trimmed) || /\bstyle\s*=/i.test(trimmed)) {
    throw new Error(`${label}: 检测到 style 标签或内联 style 属性`);
  }
  if (/<filter\b/i.test(trimmed)) {
    throw new Error(`${label}: 检测到 filter 标签`);
  }
}

/**
 * 归一化根 `<svg>` 标签：显式 24×24、数值 viewBox、fill="currentColor"，
 * 保留原始 `<title>` / `<path>` / `<g>` 几何数据不动，剥离内联 style。
 */
function normalizeSvg(rawSvg, label) {
  const match = rawSvg.trim().match(/^<svg\b([^>]*)>([\s\S]*)<\/svg>$/i);
  if (!match) {
    throw new Error(`${label}: 无法解析 <svg> 根元素`);
  }
  const [, rawAttrs, inner] = match;
  const viewBox = extractAttr(rawAttrs, "viewBox");
  if (!viewBox) {
    throw new Error(`${label}: 上游 SVG 缺少 viewBox`);
  }
  const fillRule = extractAttr(rawAttrs, "fill-rule");
  const attrs = [
    'xmlns="http://www.w3.org/2000/svg"',
    'width="24"',
    'height="24"',
    `viewBox="${viewBox}"`,
    'fill="currentColor"',
  ];
  if (fillRule) {
    attrs.push(`fill-rule="${fillRule}"`);
  }
  const normalized = `<svg ${attrs.join(" ")}>${inner}</svg>\n`;
  assertMonochromeSanitized(normalized, label);
  return normalized;
}

function packAndExtract(pkgSpec, workDir, destSubdir) {
  const packed = execFileSync("npm", ["pack", pkgSpec, "--quiet"], {
    cwd: workDir,
    encoding: "utf8",
  })
    .trim()
    .split(/\r?\n/)
    .at(-1);
  if (!packed) {
    throw new Error(`npm pack ${pkgSpec} 未返回归档文件名`);
  }
  const outDir = join(workDir, destSubdir);
  mkdirSync(outDir, { recursive: true });
  execFileSync("tar", ["-xzf", join(workDir, packed), "-C", outDir]);
  return join(outDir, "package");
}

function expectedSvgSet() {
  return new Set([
    ...PROJECT_OWNED_SVGS,
    ...VENDOR_OFFICIAL_SVGS,
    ...LOBEHUB_ALLOWLIST.map(([outFile]) => outFile),
    ...SIMPLE_ICONS_ALLOWLIST.map(([outFile]) => outFile),
  ]);
}

function runCheck() {
  const expected = expectedSvgSet();
  const actual = readdirSync(ICONS_DIR).filter((name) => name.endsWith(".svg"));
  const missing = [...expected].filter((f) => !actual.includes(f)).sort();
  const extra = actual.filter((f) => !expected.has(f)).sort();

  if (missing.length > 0) {
    throw new Error(`缺少白名单 SVG：${missing.join(", ")}`);
  }
  if (extra.length > 0) {
    throw new Error(`存在白名单之外的 SVG（禁止手绘）：${extra.join(", ")}`);
  }
  for (const licenseFile of ["LICENSE-lobehub-icons.txt", "LICENSE-simple-icons.txt"]) {
    if (!existsSync(join(ICONS_DIR, licenseFile))) {
      throw new Error(`缺少许可文件：${licenseFile}`);
    }
  }
  for (const svgFile of actual) {
    const content = readFileSync(join(ICONS_DIR, svgFile), "utf8");
    assertMonochromeSanitized(content, svgFile);
  }
  console.log(
    `sync-icons --check 通过：${actual.length} 个 SVG（${PROJECT_OWNED_SVGS.size} 自持 + ${LOBEHUB_ALLOWLIST.length} LobeHub + ${SIMPLE_ICONS_ALLOWLIST.length} Simple Icons + ${VENDOR_OFFICIAL_SVGS.size} 官方品牌标），0 违规。`,
  );
}

function runSync() {
  mkdirSync(ICONS_DIR, { recursive: true });
  const workDir = mkdtempSync(join(tmpdir(), "zenpie-sync-icons-"));
  try {
    const lobeDir = packAndExtract(LOBEHUB_PKG, workDir, "lobehub");
    const siDir = packAndExtract(SIMPLE_ICONS_PKG, workDir, "simple-icons");

    for (const [outFile, slug] of LOBEHUB_ALLOWLIST) {
      const srcPath = join(lobeDir, "icons", `${slug}.svg`);
      if (!existsSync(srcPath)) {
        throw new Error(`${LOBEHUB_PKG} 中不存在 icons/${slug}.svg`);
      }
      const normalized = normalizeSvg(
        readFileSync(srcPath, "utf8"),
        `${LOBEHUB_PKG}/icons/${slug}.svg`,
      );
      writeFileSync(join(ICONS_DIR, outFile), normalized, "utf8");
    }

    for (const [outFile, slug] of SIMPLE_ICONS_ALLOWLIST) {
      const srcPath = join(siDir, "icons", `${slug}.svg`);
      if (!existsSync(srcPath)) {
        throw new Error(`${SIMPLE_ICONS_PKG} 中不存在 icons/${slug}.svg`);
      }
      const normalized = normalizeSvg(
        readFileSync(srcPath, "utf8"),
        `${SIMPLE_ICONS_PKG}/icons/${slug}.svg`,
      );
      writeFileSync(join(ICONS_DIR, outFile), normalized, "utf8");
    }

    // 写入上游许可文本
    writeFileSync(join(ICONS_DIR, "LICENSE-lobehub-icons.txt"), LOBEHUB_LICENSE_TEXT, "utf8");
    const siLicenseSrc = join(siDir, "LICENSE.md");
    if (!existsSync(siLicenseSrc)) {
      throw new Error(`${SIMPLE_ICONS_PKG} 缺少 LICENSE.md`);
    }
    const siLicenseRaw = readFileSync(siLicenseSrc, "utf8");
    writeFileSync(
      join(ICONS_DIR, "LICENSE-simple-icons.txt"),
      `Source: ${SIMPLE_ICONS_PKG} (https://simpleicons.org/)\n\n${siLicenseRaw}`,
      "utf8",
    );

    // 清理白名单之外的手绘/遗留 SVG（保留 zenpie-mark.svg）
    const expected = expectedSvgSet();
    const removed = [];
    for (const entry of readdirSync(ICONS_DIR)) {
      if (entry.endsWith(".svg") && !expected.has(entry)) {
        unlinkSync(join(ICONS_DIR, entry));
        removed.push(entry);
      }
    }

    console.log(
      `已同步 ${LOBEHUB_ALLOWLIST.length} 个 LobeHub 图标（${LOBEHUB_PKG}）+ ` +
        `${SIMPLE_ICONS_ALLOWLIST.length} 个 Simple Icons 图标（${SIMPLE_ICONS_PKG}）。` +
        (removed.length > 0 ? `已清理遗留手绘 SVG：${removed.join(", ")}。` : ""),
    );
  } finally {
    rmSync(workDir, { recursive: true, force: true });
  }
  runCheck();
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (process.argv.includes("--check")) {
    runCheck();
  } else {
    runSync();
  }
}
