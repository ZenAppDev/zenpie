"""Capture Light/Dark Retina WKWebView screenshots + macOS native tray screenshot + E2E proof."""
from concurrent.futures import ThreadPoolExecutor, as_completed
import ctypes
import json
import os
import pathlib
import subprocess
import sys
import time

from page import build

HERE = pathlib.Path(__file__).resolve().parent
SHOTS = [
    ('agents', 'Agent 列表'),
    ('agent-drawer', 'Agent 配置抽屉'),
    ('ext', '工具列表'),
    ('ext-drawer', '全局规则抽屉'),
    ('ext-add', '添加工具抽屉'),
    ('kit-drawer', '新建套件抽屉'),
    ('vendors', '供应商列表'),
    ('vendor-drawer', '供应商配置抽屉'),
    ('drawer-leave', '未保存拦截 · 供应商密钥'),
    ('new-vendor', '添加供应商抽屉'),
    ('found-agents', '本机可用的 Agent · 胶囊栏'),
    ('add-drawer', '添加 Agent 抽屉 · 可隐藏已发现项'),
    ('first-agents', '首次使用 · 未添加 Agent'),
    ('first-agents-open', '首次使用 · 展开'),
    ('model-list', '模型列表 · 60 个模型'),
    ('many-agents', '9 个 Agent'),
    ('many-ext', '9 个 Agent 的工具表'),
    ('many-kits', '40 个套件的工具表'),
    ('many-drawer', '9 个 Agent 的工具抽屉'),
    ('live', '实时请求'),
    ('live-heavy', '实时请求 · 高并发与分页压力'),
    ('usage', '用量统计 · 零散时段'),
    ('usage-heavy', '用量统计 · 24 小时满载与多模型'),
    ('offer-list', '供应商 · 16 个模型的下拉'),
    ('routes', '模型路由（供应商页）'),
    ('settings', '系统设置'),
    ('settings-network', '网络 · 当前生效与直连名单'),
    ('settings-sync', '节点与同步 · 远程节点与待同步'),
    ('gateway-missing', '未安装本机网关'),
    ('settings-local', '本机应用 · 未安装本机网关'),
    ('settings-update', '本机应用 · 桌面端与网关均可更新'),
    ('settings-policy', '本机应用 · 更新策略在卡内展开'),
    ('found-agents-en', '英文 · 本机可用的 Agent'),
    ('usage-en', '英文 · 用量统计'),
    ('gateway-missing-en', '英文 · 未安装本机网关'),
    ('settings-local-en', '英文 · 本机应用 · 未安装本机网关'),
    ('settings-update-en', '英文 · 本机应用 · 均可更新'),
    ('responsive-860', '最小窗宽 860×520 · AddStrip 与窄窗布局'),
    ('responsive-1024', '中等断点 1024×720 · 用量 QuotaCard'),
]
SHOT_IDS = [shot_id for shot_id, _ in SHOTS]
SHOT_SET = set(SHOT_IDS)


def resolve_shots(requested: list[str]) -> list[tuple[str, str]]:
    if not requested:
        return list(SHOTS)
    unknown = [name for name in requested if name not in SHOT_SET]
    if unknown:
        raise ValueError(
            f"ERROR: unknown gallery shot(s): {', '.join(unknown)}\n"
            f"Valid shots: {', '.join(SHOT_IDS)}"
        )
    wanted = set(requested)
    return [item for item in SHOTS if item[0] in wanted]


ICONS = HERE.parent.parent / 'apps/desktop-ui/node_modules/@lobehub/icons-static-svg/icons'

GALLERY_JS = r"""
(async () => {
  const invoke = window.__TAURI_INTERNALS__.invoke;
  const call = (cmd, args = {}) => invoke('dispatch', { cmd, args });
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  // A locked screen or a covered window gets no frames, and the page would wait for them forever.
  const nativeFrame = window.requestAnimationFrame.bind(window);
  const nativeCancel = window.cancelAnimationFrame.bind(window);
  const frames = new Map();
  let lastFrame = 1e9;
  window.cancelAnimationFrame = (id) => {
    const frame = frames.get(id);
    if (!frame) return nativeCancel(id);
    frames.delete(id);
    nativeCancel(frame.native);
    clearTimeout(frame.timer);
  };
  window.requestAnimationFrame = (cb) => {
    const id = ++lastFrame;
    const run = (t) => {
      if (!frames.has(id)) return;
      window.cancelAnimationFrame(id);
      cb(t);
    };
    frames.set(id, { native: nativeFrame(run), timer: setTimeout(() => run(performance.now()), 120) });
    return id;
  };
  const raf2 = () => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  const waitFor = async (fn, ms = 20000) => {
    const end = Date.now() + ms;
    while (Date.now() < end) {
      const v = await fn();
      if (v) return v;
      await sleep(50);
    }
    throw new Error('timeout waiting for condition');
  };

  const auditDom = (shotName) => {
    const violations = [];
    if (document.documentElement.scrollWidth > window.innerWidth + 1) {
      violations.push(`${shotName}: horizontal overflow (${document.documentElement.scrollWidth} > ${window.innerWidth})`);
    }
    const visible = (el) => {
      if (el.closest('[inert], [aria-hidden="true"]')) return false;
      const st = getComputedStyle(el);
      if (st.display === 'none' || st.visibility === 'hidden' || parseFloat(st.opacity) === 0) return false;
      const rect = el.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0;
    };
    for (const el of document.querySelectorAll('*')) {
      if (el instanceof SVGElement && el.tagName.toLowerCase() !== 'text') continue;
      if (!visible(el)) continue;
      if (el instanceof HTMLElement && el.style.gridTemplateColumns && el.style.gridTemplateColumns.includes('repeat(0')) {
        violations.push(`${shotName}: invalid grid repeat(0) on ${el.tagName.toLowerCase()}`);
      }
      const st = getComputedStyle(el);
      if (/auto|scroll/.test(st.overflowX + st.overflowY) && st.scrollbarWidth !== 'none') {
        violations.push(`${shotName}: native scrollbar (${st.scrollbarWidth}) on ${el.dataset?.slot || el.className.toString().slice(0, 40)}`);
      }
      if (el.tagName === 'BUTTON') {
        const label =
          (el.getAttribute('aria-label') || '').trim() ||
          (el.getAttribute('title') || '').trim() ||
          (el.getAttribute('aria-labelledby') ? (document.getElementById(el.getAttribute('aria-labelledby'))?.textContent || '').trim() : '') ||
          (el.innerText || '').trim();
        if (!label) {
          violations.push(`${shotName}: button missing accessible name (${el.getAttribute('data-t') || el.className.toString().slice(0, 40)})`);
        }
      }
      const hasDirectText = Array.from(el.childNodes).some((n) => n.nodeType === 3 && n.textContent && n.textContent.trim().length > 0);
      if (hasDirectText) {
        const fs = parseFloat(getComputedStyle(el).fontSize);
        if (Number.isFinite(fs) && fs < 11.9) {
          violations.push(`${shotName}: font-size ${fs.toFixed(1)}px < 12px on "${(el.textContent || '').trim().slice(0, 24)}"`);
        }
      }
    }
    if (violations.length > 0) {
      report.domViolations.push(...violations.slice(0, 10));
    }
  };

  // Relative luminance contrast of a text element against what is painted behind it, opacity included.
  const ink = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  const rgba = (color) => {
    ink.clearRect(0, 0, 1, 1);
    ink.fillStyle = color;
    ink.fillRect(0, 0, 1, 1);
    const [r, g, b, a] = ink.getImageData(0, 0, 1, 1).data;
    return [r, g, b, a / 255];
  };
  const over = (top, under) => [0, 1, 2].map((i) => top[i] * top[3] + under[i] * (1 - top[3]));
  const luminance = (c) => {
    const [r, g, b] = c.map((v) => v / 255).map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const contrastOf = (el) => {
    const chain = [];
    for (let e = el; e; e = e.parentElement) chain.unshift(e);
    let under = [255, 255, 255];
    let opacity = 1;
    for (const e of chain) {
      const st = getComputedStyle(e);
      opacity *= parseFloat(st.opacity);
      under = over(rgba(st.backgroundColor), under);
    }
    const text = rgba(getComputedStyle(el).color);
    const [a, b] = [luminance(over([...text.slice(0, 3), text[3] * opacity], under)), luminance(under)];
    return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
  };
  // The gateway may push its real state at any moment, and the showcase takes its place again a little later.
  // So a check fails only when it stays wrong.
  const expect = async (what, ok) => {
    for (let i = 0; i < 20; i++) {
      if (ok()) return;
      await sleep(100);
    }
    report.domViolations.push(what());
  };

  const toasts = () => [...document.querySelectorAll('[data-slot^="toast"] button')];
  /** Takes the picture once no toast lies over it. */
  const shoot = async (name) => {
    for (let i = 0; i < 40 && toasts().length > 0; i++) {
      if ((await call('get_snapshot')).lastNotice) await call('clear_notice');
      toasts().forEach((b) => b.click());
      await sleep(100);
    }
    if (toasts().length > 0) report.domViolations.push(`${name}: a toast covers the picture`);
    await raf2();
    await call('verify_capture_png', { name: `${name}-${theme}.png` });
  };

  const snap = async (name, before) => {
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    await sleep(420);
    if (before) await before();
    await raf2();
    auditDom(name);
    await shoot(name);
    report.steps.push(name);
  };

  const theme = document.documentElement.classList.contains('dark') ? 'dark' : 'light';
  const selected = new Set(SELECTED_SHOTS);
  const want = (name) => selected.has(name);
  const wantAny = (...names) => names.some((n) => selected.has(n));
  const report = { theme, steps: [], domViolations: [] };
  // While the window is hidden, as behind a locked screen, WebKit stops transitions halfway and the pictures would show that.
  const still = document.createElement('style');
  still.textContent = '*, *::before, *::after { transition: none !important; animation: none !important; }';
  document.head.append(still);
  const settle = () => { still.disabled = !document.hidden; };
  document.addEventListener('visibilitychange', settle);
  settle();
  try {
    // 1. Wait for live agents from isolated gateway so initial snapshot hydration is ready.
    await waitFor(() => document.querySelector('[data-t^="pw:"]'));
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    let switchedAgent = false;
    if (wantAny('agents', 'agent-drawer')) {
      const pw = document.querySelector('[data-t^="pw:"]');
      if (pw.getAttribute('aria-checked') !== 'true') {
        switchedAgent = true;
        pw.click();
        const turnOn = await waitFor(
          () =>
            document.querySelector('[data-t="turn-on"]') ||
            document.querySelector('[data-t^="pw:"]')?.getAttribute('aria-checked') === 'true',
          20000,
        );
        if (turnOn instanceof HTMLElement) turnOn.click();
        await waitFor(() => document.querySelector('[data-t^="pw:"]')?.getAttribute('aria-checked') === 'true', 20000);
        await waitFor(() => !document.querySelector('[data-panel]'), 20000);
        await sleep(250);
      }
      const confBtn = document.querySelector('[data-t^="conf:"]');
      if (want('agents')) {
        if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
        await sleep(150);
        await raf2();
        auditDom('agents');
        await shoot('agents');
        report.steps.push('agents');
      }

      // 2. Open Agent drawer
      if (want('agent-drawer') && confBtn) {
        confBtn.click();
        await waitFor(() => document.querySelector('[data-panel="agent"]'));
        if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
        await sleep(280);
        await raf2();
        auditDom('agent-drawer');
        await shoot('agent-drawer');
        report.steps.push('agent-drawer');
      }
    }

    // 3. Tools page, with the rules open, the add drawer and the kit drawer
    if (wantAny('ext', 'ext-drawer', 'ext-add', 'kit-drawer')) {
      (await waitFor(() => document.querySelector('[data-t="nav:ext"]'))).click();
      const rules = await waitFor(() => document.querySelector('[data-t="item:rules:AGENTS.md"]'));
      if (want('ext')) {
        await snap('ext');
      }
      if (want('ext-drawer')) {
        rules.click();
        await snap('ext-drawer');
      }
      if (want('ext-add')) {
        document.querySelector('[data-t="addext"]').click();
        await snap('ext-add');
      }
      if (want('kit-drawer')) {
        document.querySelector('[data-t="kit:new"]').click();
        await waitFor(() => document.querySelector('[data-panel="kit"]'));
        await sleep(280);
        await raf2();
        auditDom('kit-drawer');
        await shoot('kit-drawer');
        report.steps.push('kit-drawer');
      }
    }

    // The drawer has no layer behind it: a press goes to the page. Only the outcome is checked, never a moment of a transition.
    const press = (el, x, y) => {
      const at = { bubbles: true, cancelable: true, composed: true, button: 0, clientX: x, clientY: y, pointerId: 1, isPrimary: true };
      el.dispatchEvent(new PointerEvent('pointerdown', at));
      el.dispatchEvent(new PointerEvent('pointerup', at));
      el.dispatchEvent(new MouseEvent('click', at));
    };
    const typeInto = (field, text) => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(field, text);
      field.dispatchEvent(new InputEvent('input', { bubbles: true }));
    };
    const panel = () => document.querySelector('[data-panel]')?.dataset.panel ?? null;
    const ground = () => document.querySelector('main [data-scroll]');
    const heading = () => document.getElementById('drawer-title')?.textContent;
    const rowsNow = () => [...document.querySelectorAll('main [data-drawer-row]')];

    // 4-6. Vendors page and vendor drawers
    if (wantAny('vendors', 'vendor-drawer', 'drawer-leave', 'new-vendor')) {
      const navProv = await waitFor(() => document.querySelector('[data-t="nav:prov"]'));
      navProv.click();
      await waitFor(() => document.querySelector('[data-t="addprov"]'));
      if (want('vendors')) {
        if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
        await sleep(280);
        await raf2();
        auditDom('vendors');
        await shoot('vendors');
        report.steps.push('vendors');
      }

      if (want('vendor-drawer')) {
        const pconf = document.querySelector('[data-t^="pconf:"]');
        if (pconf) {
          pconf.click();
          await waitFor(() => document.querySelector('[data-panel="vendor"]'));
          if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
          await sleep(280);
          await raf2();
          auditDom('vendor-drawer');
          await shoot('vendor-drawer');
          report.steps.push('vendor-drawer');
        }
      }

      if (want('drawer-leave')) {
        if (panel() !== 'vendor') {
          document.querySelector('[data-t^="pconf:"]').click();
          await waitFor(() => panel() === 'vendor');
          await sleep(400);
        }
        const others = rowsNow().filter((r) => r.querySelector('[data-t^="pconf:"][aria-expanded="false"]'));
        if (others[0]) {
          const [was, frame] = [heading(), document.querySelector('.drawer').getBoundingClientRect().left];
          press(others[0], 300, others[0].getBoundingClientRect().top + 4);
          await expect(() => `press: one press on another row swaps the drawer (${was} / ${heading()})`, () => panel() === 'vendor' && heading() !== was);
          await expect(() => 'press: the frame stays where it is', () => document.querySelector('.drawer').getBoundingClientRect().left === frame);
          const [bar, next] = [document.querySelector('header[data-tauri-drag-region]'), rowsNow().find((r) => r.querySelector('[data-t^="pconf:"][aria-expanded="false"]'))];
          press(bar, 400, 30);
          press(next, 300, next.getBoundingClientRect().top + 4);
          await sleep(500);
          await expect(() => 'press: a row right after the header keeps the drawer open', () => panel() === 'vendor');
        } else report.domViolations.push('press: a second vendor row is needed');
        const head = document.querySelector('header[data-tauri-drag-region]');
        press(head, 400, 30);
        await expect(() => 'press: the header closes the drawer', () => panel() === null);
        await sleep(400);
        document.querySelector('[data-t^="pconf:"]').click();
        await waitFor(() => panel() === 'vendor');
        press(ground(), 400, 700);
        await expect(() => 'press: blank ground closes the drawer', () => panel() === null);
        await sleep(400);
        document.querySelector('[data-t^="pconf:"]').click();
        await waitFor(() => panel() === 'vendor');
        const connection = () => document.querySelector('[data-panel="vendor"] [data-t="fold:connection"]')?.getBoundingClientRect().top;
        const fixedAt = connection();
        await expect(() => 'vendor: the keys come after the connection', () => fixedAt < document.querySelector('[data-t="vendor-keys"]').getBoundingClientRect().top);
        document.querySelector('[data-t="type-key"]')?.click();
        const field = await waitFor(() => document.querySelector('[data-panel="vendor"] [data-t="key"]'));
        await expect(() => `vendor: typing a key moves the connection (${fixedAt} / ${connection()})`, () => connection() === fixedAt);
        typeInto(field, 'sk-test-draft');
        await sleep(120);
        field.focus();
        document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
        await expect(() => 'press: Escape on a draft asks first', () => Boolean(document.querySelector('[data-t="draft-leave"]')));
        await expect(() => 'press: the focus stays in a drawer that a draft holds', () => document.activeElement === field);
        document.querySelector('[data-t="draft-stay"]')?.click();
        press(ground(), 400, 700);
        await expect(() => 'press: a draft holds the drawer', () => panel() === 'vendor' && Boolean(document.querySelector('[data-t="draft-leave"]')));
        await snap('drawer-leave');
        document.querySelector('[data-t="draft-stay"]')?.click();
        await expect(() => 'press: going on keeps what was typed', () => !document.querySelector('[data-t="draft-leave"]') && field.isConnected && field.value === 'sk-test-draft');
        press(ground(), 400, 700);
        (await waitFor(() => document.querySelector('[data-t="draft-discard"]'))).click();
        await expect(() => 'press: giving the draft up closes the drawer', () => panel() === null);
        await sleep(400);
      }

      if (want('new-vendor')) {
        const addProv = document.querySelector('[data-t="addprov"]');
        if (addProv) {
          addProv.click();
          await waitFor(() => document.querySelector('[data-panel="new-vendor"]'));
          await sleep(280);
          await raf2();
          auditDom('new-vendor');
          await shoot('new-vendor');
          report.steps.push('new-vendor');
          // Back on the list, a key that was typed into the form does not hold the drawer.
          document.querySelector('[data-t="any-address"]').click();
          typeInto(await waitFor(() => document.querySelector('[data-panel="new-vendor"] [data-t="key"]')), 'sk-test-draft');
          await sleep(120);
          document.querySelector('[data-panel="new-vendor"] #drawer-title button').click();
          await waitFor(() => document.querySelector('[data-t="any-address"]'));
          press(ground(), 400, 700);
          await expect(() => 'press: the list of vendors closes without a question', () => panel() === null);
          await sleep(400);
          addProv.click();
          await waitFor(() => panel() === 'new-vendor');
        }
      }
    }

    // 7-10. Synthetic showcase payloads (agents/ext/live/usage/routes/settings/gateway-missing/en)
    if (wantAny(
      'found-agents', 'add-drawer', 'first-agents', 'first-agents-open', 'model-list',
      'many-agents', 'many-ext', 'many-kits', 'many-drawer',
      'live', 'live-heavy', 'usage', 'usage-heavy', 'offer-list', 'routes', 'settings', 'settings-network', 'settings-sync',
      'gateway-missing', 'settings-local', 'settings-update', 'settings-policy',
      'found-agents-en', 'usage-en', 'gateway-missing-en', 'settings-local-en', 'settings-update-en',
      'responsive-860', 'responsive-1024',
    )) {
      if (switchedAgent) {
        // The notice of the switch above would come back with every real state and cover the pictures.
        for (let quiet = 0; quiet < 15; quiet++) {
          if ((await call('get_snapshot')).lastNotice) {
            await call('clear_notice');
            quiet = 0;
          }
          document.querySelectorAll('[data-slot^="toast"] button').forEach((b) => b.click());
          await sleep(100);
        }
      } else {
        if ((await call('get_snapshot')).lastNotice) {
          await call('clear_notice');
        }
        document.querySelectorAll('[data-slot^="toast"] button').forEach((b) => b.click());
      }
      // Subset runs may skip the live ext/vendors pages, so wait explicitly until agents,
      // extensions, and seeded vendor models are hydrated before building synthetic payloads.
      const now = await waitFor(async () => {
        const snap = await call('get_snapshot');
        if (
          snap?.agents?.length > 0 &&
          snap?.extensions?.length > 0 &&
          snap?.vendors?.length > 0 &&
          snap.vendors[0]?.models?.length > 0
        ) {
          return snap;
        }
        return null;
      }, 20000);
      const names = ['Claude Code', 'Codex', 'Pi', 'Gemini CLI', 'OpenCode', 'Cursor', 'GitHub Copilot CLI', 'Qwen Code', '一个名字特别特别长的内部 Agent_without_break'];
      const faces = ['claude', 'codex', 'pi', 'gemini', 'opencode', 'cursor', 'copilot', 'qwen', 'inner'];
      const phases = ['answering', 'idle', 'thinking', 'idle', 'failed', 'idle', 'tool', 'idle', 'idle'];
      const agents = names.map((name, i) => ({ ...now.agents[0], id: `a${i}`, canonicalId: faces[i], name, icon: ICONS[i] ?? null, on: i !== 6, takeover: i !== 6 ? 'on' : 'off', backedUp: i !== 6, phase: phases[i], takes: ['rules', 'skill', 'mcp'],
        statusText: i === 6 ? '' : { failed: '请求失败 12 秒', answering: '回答中 1234 秒', thinking: '思考中 48 秒' }[phases[i]] ?? '空闲' }));
      const tool = (kind, name, i, more) => ({ key: `${kind}:${name}`, id: name, kind, name, note: '', local: false, keys: [], source: null, lazy: true, removable: true, trying: false, tools: null, problem: null,
        usedBy: agents.filter((_, k) => (i + k) % 3 !== 0).map((a) => a.id), ...more });
      const extensions = [now.extensions[0], ...['word-check', 'pdf', 'docx', 'meeting-notes', 'frontend-design-with-a-very-long-name-indeed', 'pptx', 'xlsx'].map((n, i) => tool('skill', n, i)),
        ...['github', 'context7', 'filesystem', 'playwright'].map((n, i) => tool('mcp', n, i, { note: `npx -y @modelcontextprotocol/server-${n}`, local: true, keys: [{ name: 'API_KEY', given: i > 0 }],
          tools: Array.from({ length: 24 }, (_, k) => ({ name: `${n}_tool_${k}`, note: '读取一个文件，返回里面的文字。' })), problem: i === 3 ? '找不到 npx 这个命令' : null }))];
      // From here on the page sees only the showcase. A snapshot of the real state would close what is open and fold what
      // is unfolded, so the listeners of the page never get it.
      const { callbacks } = window.__TAURI_INTERNALS__;
      for (const [id, cb] of [...callbacks]) {
        callbacks.set(id, (data) => {
          if (data?.event === 'zenpie:snapshot' && !data.payload?.__showcaseApplied) {
            report.realSnapshotsHeld = (report.realSnapshotsHeld ?? 0) + 1;
            return;
          }
          cb(data);
        });
      }
      const emitShowcase = (payload) => invoke('plugin:event|emit', { event: 'zenpie:snapshot', payload: { ...payload, __showcaseApplied: true } });
      const many = () => emitShowcase({ ...now, agents, extensions });

      // Two agents in use and ten more programs on this machine, in the order the index gives them.
      const newAgents = [['agy', 'Antigravity CLI'], ['aider', 'Aider'], ['cursor', 'Cursor'], ['freehand', 'Freehand'], ['gemini', 'Gemini CLI'],
        ['kiro-crew', 'Kiro Crew'], ['omp', 'Oh My Pi'], ['roo', 'Roo Code'], ['trae', 'Trae'], ['zed', 'Zed']]
        .map(([canonicalId, name]) => ({ id: `agent-${canonicalId}`, canonicalId, name, found: true, paused: false, icon: null }));
      const adds = () => [...document.querySelectorAll('[data-t^="add:"]')];
      const more = () => document.querySelector('[data-t="found-more"]');
      const settled = async (payload, ready) => {
        await waitFor(async () => { await emitShowcase(payload); await raf2(); return ready(); });
        await sleep(700);
        await emitShowcase(payload);
        await raf2();
      };
      // A long box hides the native scrollbar and floats a thumb over its edge that takes no width.
      const barOf = (box) => [...(box?.parentElement?.children ?? [])].find((c) => c.dataset.slot === 'scroll-area-scrollbar');
      // `find` looks the box up each time, since a new state can draw it anew.
      const thumb = async (name, find) => {
        const facts = () => { const b = find(); return b ? { content: b.scrollHeight, box: b.clientHeight, native: getComputedStyle(b).scrollbarWidth, taken: b.offsetWidth - b.clientWidth, bar: Boolean(barOf(b)) } : {}; };
        const ready = () => { const f = facts(); return f.bar && f.content > f.box && f.native === 'none' && f.taken === 0; };
        // The box is measured with a frame, and only then does the bar come in.
        if (!await waitFor(ready).catch(() => false)) report.domViolations.push(`${name}: a floating thumb and no native scrollbar (${JSON.stringify(facts())})`);
      };
      const scroller = () => document.querySelector('main [data-scroll]');
      const edge = () => Math.round(document.querySelector('main .unit').getBoundingClientRect().right);
      const strip = () => document.querySelector('[data-t="add-strip"]');
      const addAll = () => document.querySelector('[data-t="addagent"]');
      const some = { ...now, agents: agents.slice(0, 2), newAgents };

      if (wantAny('found-agents', 'add-drawer', 'first-agents', 'first-agents-open', 'model-list', 'many-agents')) {
        document.querySelector('[data-t="nav:agents"]').click();
        if (want('found-agents')) {
          await snap('found-agents', async () => {
            await settled(some, () => strip() && document.querySelectorAll('[data-t^="conf:"]').length === 2);
            const rows = [...document.querySelectorAll('[data-t^="conf:"]')].map((b) => b.closest('.unit'));
            await expect(() => `found-agents: agents in use keep the 38px character (${rows.map((r) => r.querySelector('.pixel-svg').getAttribute('width'))})`, () => rows.every((r) => Number(r.querySelector('.pixel-svg').getAttribute('width')) === 38 * 1.5));
            await expect(() => 'found-agents: the list holds only agents that were added', () => document.querySelectorAll('main .unit').length === 2 && !more());
            await expect(() => `found-agents: ${strip().innerText}`, () => strip().innerText.startsWith('本机可用') && addAll().innerText.includes('+6 更多与添加'));
            await expect(() => `found-agents: 4 capsules in the strip (${adds().length})`, () => adds().length === 4 && adds().every((b) => strip().contains(b)));
            await expect(() => 'found-agents: the strip is one line without a border', () => strip().offsetHeight <= 56 && getComputedStyle(strip()).borderTopWidth === '0px' && strip().scrollWidth <= strip().clientWidth);
            await expect(() => `found-agents: rows keep a 16px margin on the right (${window.innerWidth - edge()})`, () => window.innerWidth - edge() === 16);
          });
        }
        if (want('add-drawer')) {
          const others = Array.from({ length: 12 }, (_, i) => ({ id: `agent-other-${i}`, canonicalId: `other-${i}`, name: `其他 Agent ${i + 1}`, found: false, paused: false, icon: null }));
          await snap('add-drawer', async () => {
            await settled({ ...some, newAgents: [...newAgents, ...others] }, () => strip());
            addAll().click();
            await waitFor(() => document.querySelector('[data-t="a:agent-gemini"]'));
            await sleep(500);
            await expect(() => 'add-drawer: every detected agent can be hidden', () => newAgents.every((a) => document.querySelector(`[data-t="hide:${a.id}"]`)));
            const box = () => {
              let at = document.querySelector('[data-t="a:agent-gemini"]');
              while (at && getComputedStyle(at).overflowY !== 'scroll') at = at.parentElement;
              return at;
            };
            await thumb('add-drawer', box);
            (await waitFor(box)).scrollTop = 0;
            await sleep(900);
          });
          addAll().click();
          await waitFor(() => !document.querySelector('[data-t="a:agent-gemini"]'));
        }
        if (wantAny('first-agents', 'first-agents-open')) {
          const cold = { ...now, agents: [], newAgents };
          if (want('first-agents')) {
            await snap('first-agents', async () => {
              await settled(cold, () => more() && !document.querySelector('[data-t^="conf:"]'));
              await expect(() => `first-agents: 4 of 10 are shown at first (${adds().length})`, () => adds().length === 4 && !strip());
              await expect(() => 'first-agents: every row can be hidden', () => adds().every((b) => b.closest('.unit').querySelector('[data-t^="hide:"]')));
            });
          }
          if (want('first-agents-open')) {
            if (!want('first-agents')) {
              await settled(cold, () => more() && !document.querySelector('[data-t^="conf:"]'));
            }
            const shortEdge = edge();
            await snap('first-agents-open', async () => {
              const top = (await waitFor(more)).getBoundingClientRect().top;
              more().click();
              await sleep(500);
              await expect(() => `first-agents-open: all 10 are shown (${adds().length})`, () => adds().length === 10);
              await expect(() => 'first-agents-open: the switch stays where it was pressed', () => Math.abs((more()?.getBoundingClientRect().top ?? 1e4) - top) < 1);
              await expect(() => `first-agents-open: rows end where they did (${edge()} / ${shortEdge})`, () => edge() === shortEdge);
              const faces = () => adds().map((b) => [...b.closest('.unit').querySelectorAll('.pixel-svg path')].at(-1).getAttribute('d'));
              await expect(() => 'first-agents-open: every character has its own silhouette', () => faces().length === 10 && new Set(faces()).size === 10);
              await thumb('first-agents-open', scroller);
            });
          }
        }
        if (want('model-list')) {
          const vendor = now.choiceVendors[0]?.id ?? 'v0';
          const choices = Array.from({ length: 60 }, (_, i) => ({ ...(now.choices[0] ?? {}), id: `m-${i}`, name: `Model ${i + 1}`, vendorId: vendor, seesImages: false, context: 200000, efforts: [] }));
          let scrolling = 0;
          await snap('model-list', async () => {
            const state = { ...now, agents: agents.slice(0, 2).map((a) => ({ ...a, modelId: 'm-0', modelName: 'Model 1' })), newAgents, choices, choiceVendors: now.choiceVendors.length ? now.choiceVendors : [{ id: vendor, name: 'Vendor' }] };
            const options = () => document.querySelectorAll('[data-slot="model-picker-content"] [role="option"]');
            const list = () => document.querySelector('[data-slot="model-picker-content"] [data-slot="scroll-area-viewport"]');
            const only = (n) => settled({ ...state, choices: choices.slice(0, n) }, async () => {
              if (!list()) {
                document.querySelector('[data-t^="model:"]')?.click();
                await sleep(300);
              }
              return options().length === n;
            });
            await only(7);
            await expect(() => 'model-list: 7 models scroll without a thumb', () => {
              const box = list();
              if (box) box.scrollTop = 20;
              return box?.scrollTop > 0 && !barOf(box);
            });
            (await waitFor(list)).scrollTop = 0;
            await only(8);
            await thumb('model-list with 8 models', list);
            await only(60);
            report.modelRows = options().length;
            await thumb('model-list', list);
            // The picture is taken during a scroll, so the thumb is on it, and without its fade, which a covered window may not finish.
            still.disabled = false;
            scrolling = setInterval(() => {
              const box = list();
              box?.dispatchEvent(new WheelEvent('wheel', { deltaY: 2, bubbles: true }));
              if (box) box.scrollTop += 2;
            }, 30);
            await waitFor(() => barOf(list()) && Number(getComputedStyle(barOf(list())).opacity) > 0.9, 4000).catch(() => {});
          });
          clearInterval(scrolling);
          settle();
          document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
          await waitFor(() => !document.querySelector('[data-slot="model-picker-content"]'));
        }
        if (want('many-agents')) {
          // The scale of DESIGN.md, counted by what is shown. The longer list goes first: one agent more would be announced.
          const scaleOf = () => rowsNow().map((r) => `${Math.round(r.getBoundingClientRect().height)}/${getComputedStyle(r.querySelector('[data-drawer-open] > span')).fontSize}`);
          for (const [n, want] of [[6, '64/14px'], [5, '80/15.5px']]) {
            await settled({ ...now, agents: agents.slice(0, n) }, () => rowsNow().length === n);
            await expect(() => `rows: ${n} agents read ${[...new Set(scaleOf())]}, not ${want}`, () => scaleOf().every((s) => s === want));
          }
          await snap('many-agents', async () => {
            const from = performance.now();
            await waitFor(async () => {
              await many();
              return document.querySelectorAll('.unit svg.pixel-svg').length >= names.length;
            });
            report.charactersMs = Math.round(performance.now() - from);
          });
        }
      }

      if (wantAny('many-ext', 'many-kits', 'many-drawer')) {
        document.querySelector('[data-t="nav:ext"]').click();
        await many();
        if (want('many-ext')) {
          await snap('many-ext', many);
        }
        if (want('many-kits')) {
          const kits = Array.from({ length: 40 }, (_, i) => ({ id: `kit-${i}`, name: `套件 ${i + 1}`, items: [] }));
          await snap('many-kits', async () => {
            await settled({ ...now, agents, extensions, kits }, () => document.querySelector('[data-t="kit:kit-39"]'));
            await thumb('many-kits', () => document.querySelector('main [data-slot="nav-rail"]').closest('[data-slot="scroll-area-viewport"]'));
          });
        }
        if (want('many-drawer')) {
          // A snapshot of the real state may have come in between and taken the place of this one.
          (await waitFor(async () => { await many(); return document.querySelector('[data-t="item:mcp:github"]'); })).click();
          await snap('many-drawer', async () => {
            await many();
            const folds = () => [...document.querySelectorAll('[data-panel="ext"] [data-t^="fold:"]')];
            await expect(() => 'many-drawer: a warning is never folded away', () => document.querySelector('[data-panel="ext"] [data-notice="warn"]')?.offsetHeight > 0);
            await expect(() => 'many-drawer: the tools rest folded', () => folds().some((f) => f.dataset.t === 'fold:tools' && f.getAttribute('aria-expanded') === 'false'));
          });
        }
      }

      // 8. Live, Usage, Fallback Routes (in Vendors), and Settings pages with rich showcase data
      let richState = null;
      if (wantAny('live', 'live-heavy', 'usage', 'usage-heavy', 'offer-list', 'routes', 'settings', 'settings-network', 'settings-sync', 'usage-en', 'responsive-860', 'responsive-1024')) {
        const t0 = Date.now();
        const iso = (minutes) => new Date(t0 + minutes * 60000 + 30000).toISOString();
        const [soon, later, month] = [iso(3 * 60 + 18), iso(4 * 1440 + 125), iso(12 * 1440)];
        const quotedVendors = now.vendors.map((v, i) => ({
          ...v,
          quota: v.quota ?? (i === 0
            ? {
                used: 22, remaining: 78, text: '剩余 78% · 5小时', resetsAt: soon, plan: 'Max', balanceText: null,
                windows: [
                  { name: '5小时', used: 22, remaining: 78, resetsAt: soon, aside: false },
                  { name: '本周', used: 38, remaining: 62, resetsAt: later, aside: false },
                ],
              }
            : {
                used: 41, remaining: 59, text: '剩余 59% · 本月', resetsAt: month, plan: 'Plus', balanceText: null,
                windows: [{ name: '本月', used: 41, remaining: 59, resetsAt: month, aside: false }],
              }),
        }));
        const dayStart = new Date(new Date(t0).setHours(0, 0, 0, 0)).getTime();
        const sparseSeries = [
          { h: 9, req: 12, err: 0, inp: 34000, out: 14000, cr: 112000, cost: 0.28 },
          { h: 10, req: 24, err: 1, inp: 68000, out: 29000, cr: 240000, cost: 0.56 },
          { h: 14, req: 31, err: 0, inp: 86000, out: 38000, cr: 318000, cost: 0.74 },
          { h: 15, req: 19, err: 0, inp: 52000, out: 21000, cr: 184000, cost: 0.42 },
          { h: 20, req: 26, err: 1, inp: 72000, out: 31000, cr: 264000, cost: 0.61 },
        ].map((x) => ({
          bucketStartMs: dayStart + x.h * 3600000,
          requests: x.req, errorRequests: x.err, inputTokens: x.inp + x.cr, outputTokens: x.out,
          cacheReadTokens: x.cr, totalTokens: x.inp + x.cr + x.out, billedCostUsd: x.cost,
        }));
        const full24Series = Array.from({ length: 24 }, (_, h) => {
          const wave = 0.45 + 0.55 * Math.abs(Math.sin((h + 2) * 0.45));
          const fresh = Math.round(62000 * wave);
          const out = Math.round(24000 * wave);
          const cr = Math.round(220000 * wave);
          const inp = fresh + cr;
          return {
            bucketStartMs: dayStart + h * 3600000,
            requests: Math.max(4, Math.round(24 * wave)),
            errorRequests: h === 7 || h === 19 ? 1 : 0,
            inputTokens: inp, outputTokens: out, cacheReadTokens: cr,
            totalTokens: inp + out, billedCostUsd: Number((0.52 * wave).toFixed(2)),
          };
        });
        const heavyModels = [
          'anthropic/claude-opus-5-6', 'anthropic/claude-sonnet-4-6', 'openai/gpt-5.3-codex',
          'openai/gpt-5.4-mini', 'google/gemini-3.1-pro', 'deepseek/deepseek-v4',
          'moonshot/kimi-k3', 'zhipu/glm-5.3', 'qwen/qwen3-coder',
          'minimax/minimax-m3', 'openrouter/auto-coding', 'anthropic/claude-haiku-4-5',
          'deepseek/deepseek-v4-flash', 'google/gemini-3-flash',
        ].map((id, i) => {
          const fresh = Math.max(8000, 180000 - i * 11000);
          const out = Math.max(3000, 74000 - i * 4500);
          const cr = Math.max(12000, 640000 - i * 40000);
          const inp = fresh + cr;
          return {
            key: id, label: id.split('/')[1],
            requests: Math.max(3, 64 - i * 4), failedRequests: i % 5 === 0 ? 1 : 0,
            inputTokens: inp,
            outputTokens: out,
            cacheReadTokens: cr,
            totalTokens: inp + out,
            billedCostUsd: Number(Math.max(0.05, 1.85 - i * 0.12).toFixed(2)),
            avgTtftMs: 280 + i * 24, avgTps: Number((96 - i * 2.6).toFixed(1)),
            cacheHitRatePct: Math.max(38, 84 - i * 3),
          };
        });
        const heavyInflight = [
          { requestId: 'inf-1', agentId: 'a0', agentName: 'Claude Code', canonicalId: 'claude', model: 'claude-opus-5-6', provider: 'Anthropic', phase: 'answering', phaseText: '回答中', activeTool: null, elapsedSecs: 6, ttftMs: 340, outputTokensEst: 620, inputTokens: 66000, cacheReadTokens: 53460, liveTps: 92.4, contextWindow: 1000000 },
          { requestId: 'inf-2', agentId: 'a1', agentName: 'Codex', canonicalId: 'codex', model: 'gpt-5.3-codex', provider: 'OpenAI', phase: 'tool', phaseText: '调用工具', activeTool: 'run_command', elapsedSecs: 11, ttftMs: 410, outputTokensEst: 280, inputTokens: null, cacheReadTokens: null, liveTps: 78.1, contextWindow: 256000 },
          { requestId: 'inf-3', agentId: 'a2', agentName: 'Pi', canonicalId: 'pi', model: 'deepseek-v4', provider: 'DeepSeek', phase: 'thinking', phaseText: '思考中', activeTool: null, elapsedSecs: 3, ttftMs: null, outputTokensEst: null, inputTokens: null, cacheReadTokens: null, liveTps: null, contextWindow: 128000 },
          { requestId: 'inf-4', agentId: 'a3', agentName: 'Gemini CLI', canonicalId: 'gemini', model: 'gemini-3.1-pro', provider: 'Google', phase: 'answering', phaseText: '回答中', activeTool: null, elapsedSecs: 8, ttftMs: 390, outputTokensEst: 510, inputTokens: 38000, cacheReadTokens: 24320, liveTps: 88.0, contextWindow: 1000000 },
          { requestId: 'inf-5', agentId: 'a4', agentName: 'OpenCode', canonicalId: 'opencode', model: 'kimi-k3', provider: 'Kimi', phase: 'routing', phaseText: '连接中', activeTool: null, elapsedSecs: 1, ttftMs: null, outputTokensEst: null, inputTokens: null, cacheReadTokens: null, liveTps: null, contextWindow: 200000 },
        ];
        const heavyAgents = [['Claude Code', 'claude'], ['Codex', 'codex'], ['Pi', 'pi'], ['Gemini CLI', 'gemini']];
        const heavyTraces = Array.from({ length: 45 }, (_, i) => {
          const [agName, cid] = heavyAgents[i % heavyAgents.length];
          const fail = i % 11 === 4;
          const reroute = !fail && i % 5 === 1;
          const cr = fail ? 0 : 22000 + (i % 7) * 8500;
          const cw = fail ? 0 : (i % 3 === 0 ? 1800 : 0);
          const fresh = 6000 + (i % 8) * 3200;
          return {
            requestId: `tr-h-${i + 1}`,
            startedAtMs: t0 - (i + 1) * 19000,
            agent: agName, canonicalId: cid,
            model: heavyModels[i % 6].label,
            provider: reroute ? 'OpenRouter' : ['Anthropic', 'OpenAI', 'DeepSeek', 'Google'][i % 4],
            routeName: i % 2 === 0 ? 'coding-fallback' : null,
            status: fail ? 429 : 200,
            totalMs: fail ? 520 : 1800 + (i % 7) * 620,
            ttftMs: fail ? null : 290 + (i % 6) * 55,
            generationMs: fail ? null : 1400 + (i % 7) * 550,
            tps: fail ? null : Number((72 + (i % 5) * 6.2).toFixed(1)),
            inputTokens: fresh + cr + cw,
            outputTokens: fail ? 0 : 280 + (i % 6) * 140,
            cacheReadTokens: cr,
            cacheWriteTokens: cw,
            reasoningTokens: i % 4 === 0 ? 190 : 0,
            contextWindow: 200000,
            billedCostUsd: fail ? 0 : Number((0.008 + (i % 5) * 0.006).toFixed(4)),
            cacheSavedUsd: fail ? 0 : Number((0.015 + (i % 4) * 0.009).toFixed(4)),
            translated: false,
            stopReason: fail ? null : 'end_turn',
            errorSummary: fail ? '上游返回 429 限流，已进入冷却队列' : null,
            chain: `${cid} → provider`,
            toolCalls: i % 3 === 0 ? [{name: 'read_file', count: 1}] : [],
            hopsCount: reroute ? 2 : 1,
            hops: reroute
              ? [
                  { provider: 'OpenAI', model: heavyModels[i % 6].label, status: 429, latencyMs: 480, outcome: 'failed', detail: '限流回退' },
                  { provider: 'OpenRouter', model: heavyModels[i % 6].label, status: 200, latencyMs: 3120, outcome: 'ok', detail: '自动接管' },
                ]
              : [{ provider: 'Anthropic', model: heavyModels[i % 6].label, status: fail ? 429 : 200, latencyMs: 2100, outcome: fail ? 'failed' : 'ok', detail: null }],
          };
        });
        richState = {
          ...now,
          agents,
          vendors: quotedVendors,
          remoteQuotas: [['n1', 'Mac Studio', quotedVendors[0].quota], ['n2', '上海机房推理节点_production_gpu_01', { ...quotedVendors[0].quota, plan: 'Enterprise' }]]
            .map(([nodeId, nodeName, quota]) => ({ nodeId, nodeName, plugin: 'provider-anthropic', id: 'anthropic', name: 'Anthropic', quota })),
          extensions,
          inflight: [{
            requestId: 'live-1', agentId: 'a0', agentName: 'Claude Code', canonicalId: 'claude',
            model: 'claude-sonnet-4-6', provider: 'Anthropic', phase: 'answering', phaseText: '回答中',
            activeTool: null, elapsedSecs: 4, ttftMs: 360, outputTokensEst: 420, inputTokens: 42000, cacheReadTokens: 32760, liveTps: 86.4, contextWindow: 200000,
          }],
          flow: { tokPerSec: 84.2, p50TtftMs: 360, requestsLastMin: 9 },
          traces: [
            {
              requestId: 'tr-1', startedAtMs: t0 - 25000, agent: 'Claude Code', canonicalId: 'claude',
              model: 'claude-sonnet-4-6', provider: 'Anthropic', routeName: 'coding-fallback', status: 200,
              totalMs: 4120, ttftMs: 340, generationMs: 3780, tps: 88.6,
              inputTokens: 66400, outputTokens: 640, cacheReadTokens: 49800, cacheWriteTokens: 2400,
              reasoningTokens: 210, contextWindow: 200000, billedCostUsd: 0.0182, cacheSavedUsd: 0.0448,
              translated: false, stopReason: 'tool_use', errorSummary: null,
              chain: 'claude → anthropic/claude-sonnet-4-6', toolCalls: [{name: 'read_file', count: 2}, {name: 'edit_file', count: 1}], hopsCount: 1,
              hops: [{ provider: 'Anthropic', model: 'claude-sonnet-4-6', status: 200, latencyMs: 4120, outcome: 'ok', detail: null }],
            },
            {
              requestId: 'tr-2', startedAtMs: t0 - 82000, agent: 'Codex', canonicalId: 'codex',
              model: 'gpt-5.3-codex', provider: 'OpenRouter', routeName: 'coding-fallback', status: 200,
              totalMs: 5340, ttftMs: 520, generationMs: 4210, tps: 74.1,
              inputTokens: 42000, outputTokens: 510, cacheReadTokens: 32400, cacheWriteTokens: 0,
              reasoningTokens: 180, contextWindow: 256000, billedCostUsd: 0.0145, cacheSavedUsd: 0.021,
              translated: false, stopReason: 'end_turn', errorSummary: null,
              chain: 'codex → openai(429) → openrouter/gpt-5.3-codex(200)', toolCalls: [{name: 'run_command', count: 1}], hopsCount: 2,
              hops: [
                { provider: 'OpenAI', model: 'gpt-5.3-codex', status: 429, latencyMs: 610, outcome: 'failed', detail: '限流回退' },
                { provider: 'OpenRouter', model: 'gpt-5.3-codex', status: 200, latencyMs: 4730, outcome: 'ok', detail: '自动接管' },
              ],
            },
            {
              requestId: 'tr-3', startedAtMs: t0 - 155000, agent: 'Pi', canonicalId: 'pi',
              model: 'deepseek-v4', provider: 'DeepSeek', routeName: null, status: 429,
              totalMs: 540, ttftMs: null, generationMs: null, tps: null,
              inputTokens: 3200, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0,
              reasoningTokens: 0, contextWindow: 128000, billedCostUsd: 0, cacheSavedUsd: 0,
              translated: false, stopReason: null, errorSummary: '上游返回 429 限流，已进入冷却队列',
              chain: 'pi → deepseek/deepseek-v4（429）', toolCalls: [], hopsCount: 1,
              hops: [{ provider: 'DeepSeek', model: 'deepseek-v4', status: 429, latencyMs: 540, outcome: 'failed', detail: 'rate_limit_exceeded' }],
            },
          ],
          usageStatus: { available: true, reason: null, pluginId: 'observer-sqlite' },
          usageSummary: {
            available: true, range: 'today', requests: 112, errorRequests: 2,
            inputTokens: 1430000, outputTokens: 133000, cacheReadTokens: 1118000, cacheWriteTokens: 48000,
            reasoningTokens: 31200, totalTokens: 1563000, cacheHitRatePct: 78.2, avgTtftMs: 410, p50TtftMs: 360,
            outputTps: 84.2, billedCostUsd: 2.61, cacheSavedUsd: 1.84,
            timeseries: sparseSeries,
            byAgent: [
              { key: 'claude', label: 'Claude Code', requests: 72, failedRequests: 1, inputTokens: 984000, outputTokens: 89000, cacheReadTokens: 780000, totalTokens: 1073000, billedCostUsd: 1.78, avgTtftMs: 360, avgTps: 88.4, cacheHitRatePct: 79.3 },
              { key: 'codex', label: 'Codex', requests: 28, failedRequests: 1, inputTokens: 334000, outputTokens: 31000, cacheReadTokens: 256000, totalTokens: 365000, billedCostUsd: 0.62, avgTtftMs: 440, avgTps: 76.2, cacheHitRatePct: 76.6 },
              { key: 'pi', label: 'Pi', requests: 12, failedRequests: 0, inputTokens: 112000, outputTokens: 13000, cacheReadTokens: 82000, totalTokens: 125000, billedCostUsd: 0.21, avgTtftMs: 390, avgTps: 91.5, cacheHitRatePct: 73.2 },
            ],
            byModel: heavyModels.slice(0, 3),
            byProvider: [
              { key: 'anthropic', label: 'Anthropic', requests: 72, failedRequests: 1, inputTokens: 984000, outputTokens: 89000, cacheReadTokens: 780000, totalTokens: 1073000, billedCostUsd: 1.78, avgTtftMs: 360, avgTps: 88.4, cacheHitRatePct: 79.3 },
              { key: 'openai', label: 'OpenAI', requests: 28, failedRequests: 1, inputTokens: 334000, outputTokens: 31000, cacheReadTokens: 256000, totalTokens: 365000, billedCostUsd: 0.62, avgTtftMs: 440, avgTps: 76.2, cacheHitRatePct: 76.6 },
            ],
          },
          router: {
            active: true, pluginId: 'router-smart', defaultRoute: 'coding-fallback',
            routes: [{
              enabled: true, name: 'coding-fallback', displayName: '编程模型路由', strategy: 'failover',
              candidates: [
                { enabled: true, target: 'provider', provider: 'anthropic', model: 'claude-sonnet-4-6', qualifiedId: 'anthropic/claude-sonnet-4-6' },
                { enabled: true, target: 'provider', provider: 'openai', model: 'gpt-5.3-codex', qualifiedId: 'openai/gpt-5.3-codex' },
              ],
              breakerState: 'closed',
            }],
            directModels: [['anthropic', 'Anthropic', 'claude-sonnet-4-6', 'Claude Sonnet 4.6'], ['openai', 'OpenAI', 'gpt-5.3-codex', 'GPT-5.3 Codex']]
              .map(([vendorId, vendorName, id, name]) => ({ id: `${vendorId}/${id}`, model: id, name, vendorId, vendorName, vendorIcon: null, enabled: true, isPeer: false })),
          },
        };
        const rich = () => emitShowcase(richState);
        const heavy = () => emitShowcase({
          ...now,
          agents,
          vendors: quotedVendors,
          extensions,
          inflight: heavyInflight,
          flow: { tokPerSec: 89.6, p50TtftMs: 350, requestsLastMin: 24 },
          traces: heavyTraces,
          usageStatus: { available: true, reason: null, pluginId: 'observer-sqlite' },
          usageSummary: {
            available: true, range: 'today', requests: 412, errorRequests: 2,
            inputTokens: 5100000, outputTokens: 438000, cacheReadTokens: 3980000, cacheWriteTokens: 148000,
            reasoningTokens: 96000, totalTokens: 5538000, cacheHitRatePct: 78.0, avgTtftMs: 390, p50TtftMs: 350,
            outputTps: 89.6, billedCostUsd: 9.48, cacheSavedUsd: 6.12,
            timeseries: full24Series,
            byAgent: [
              { key: 'claude', label: 'Claude Code', requests: 210, failedRequests: 1, inputTokens: 2660000, outputTokens: 224000, cacheReadTokens: 2100000, totalTokens: 2884000, billedCostUsd: 4.92, avgTtftMs: 340, avgTps: 91.2, cacheHitRatePct: 79.0 },
              { key: 'codex', label: 'Codex', requests: 112, failedRequests: 1, inputTokens: 1400000, outputTokens: 118000, cacheReadTokens: 1090000, totalTokens: 1518000, billedCostUsd: 2.68, avgTtftMs: 420, avgTps: 82.5, cacheHitRatePct: 77.9 },
              { key: 'pi', label: 'Pi', requests: 54, failedRequests: 0, inputTokens: 632000, outputTokens: 58000, cacheReadTokens: 480000, totalTokens: 690000, billedCostUsd: 1.14, avgTtftMs: 380, avgTps: 94.1, cacheHitRatePct: 75.9 },
              { key: 'gemini', label: 'Gemini CLI', requests: 36, failedRequests: 0, inputTokens: 408000, outputTokens: 38000, cacheReadTokens: 310000, totalTokens: 446000, billedCostUsd: 0.74, avgTtftMs: 410, avgTps: 86.0, cacheHitRatePct: 76.0 },
            ],
            byModel: heavyModels,
            byProvider: [
              { key: 'anthropic', label: 'Anthropic', requests: 210, failedRequests: 1, inputTokens: 2660000, outputTokens: 224000, cacheReadTokens: 2100000, totalTokens: 2884000, billedCostUsd: 4.92, avgTtftMs: 340, avgTps: 91.2, cacheHitRatePct: 79.0 },
              { key: 'openai', label: 'OpenAI', requests: 112, failedRequests: 1, inputTokens: 1400000, outputTokens: 118000, cacheReadTokens: 1090000, totalTokens: 1518000, billedCostUsd: 2.68, avgTtftMs: 420, avgTps: 82.5, cacheHitRatePct: 77.9 },
            ],
          },
        });
        if (wantAny('live', 'live-heavy')) {
          document.querySelector('[data-t="nav:live"]').click();
          if (want('live')) {
            await snap('live', async () => {
              await waitFor(async () => { await rich(); return document.querySelector('[data-t="trace:tr-2"]'); });
              document.querySelector('[data-t="trace:tr-2"]')?.click();
              await sleep(320);
              await rich();
            });
          }
          if (want('live-heavy')) {
            await snap('live-heavy', async () => {
              await sleep(220);
              await waitFor(async () => { await heavy(); return document.querySelector('[data-t="live-inflight-expand"]') && document.querySelector('[data-t="live-next"]'); });
              await heavy();
              await raf2();
            });
          }
        }
        if (wantAny('usage', 'usage-heavy')) {
          document.querySelector('[data-t="nav:use"]').click();
          if (want('usage')) {
            await snap('usage', async () => {
              await sleep(320);
              await waitFor(async () => { await rich(); return document.body.innerText.includes('1.56M'); });
              await rich();
              await raf2();
              // Keyboard navigation follows populated hours without a Tab stop for each empty hour.
              const chart = document.querySelector('[data-t="usage-chart"]');
              await expect(() => 'usage: expected five populated hours', () => chart?.max === '4');
              if (chart) {
                chart.focus();
                Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(chart, '2');
                chart.dispatchEvent(new Event('input', { bubbles: true }));
                await expect(() => 'usage: chart cursor did not reach 14:00', () =>
                  chart.getAttribute('aria-valuetext')?.includes('14:00') && chart.parentElement.innerText.includes('14:00'));
                chart.blur();
                await raf2();
              }
              const wrong = () => {
                const cards = [...document.querySelectorAll('[data-t^="remote-quota:"]')];
                if (cards.length !== 2) return [`${cards.length} remote quota cards instead of 2`];
                return cards.flatMap((card) => [...card.querySelectorAll('span, div')]
                  .filter((el) => [...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim()))
                  .flatMap((el) => {
                    const [ratio, box, text] = [contrastOf(el), el.getBoundingClientRect(), el.textContent.trim().slice(0, 24)];
                    return [
                      ...(ratio < (el.dataset.t === 'quota-reset' && theme === 'light' ? 3 : 4.5) ? [`contrast ${ratio.toFixed(2)} < 4.5 on "${text}"`] : []),
                      ...(box.right > card.getBoundingClientRect().right || box.width <= 8 ? [`"${text}" does not fit its card`] : []),
                    ];
                  }));
              };
              await expect(() => `usage: ${wrong().join('; ')}`, () => wrong().length === 0);
              const resets = () => [...document.querySelectorAll('[data-t="remote-quota:n1"] [data-t="quota-reset"]')];
              const clock = (raw) => new Date(raw).toTimeString().slice(0, 5);
              const day = new Date(later);
              const wantResets = [
                `${new Date(soon).getDate() === new Date().getDate() ? '' : '明日 '}${clock(soon)} 重置`,
                `${day.getMonth() + 1}月${day.getDate()}日 ${clock(later)} 重置`,
              ];
              await expect(() => `usage: resets read ${resets().map((e) => e.textContent)}, not ${wantResets}`, () => resets().map((e) => e.textContent).join() === wantResets.join());
              await expect(() => `usage: time left ${resets().map((e) => e.title)}`, () => /^还有 3小时1[678]分$/.test(resets()[0].title) && /^还有 4天2小时[345]分$/.test(resets()[1].title));
              await expect(() => `usage: a reset is cut off`, () => [...document.querySelectorAll('[data-t="quota-reset"]')].every((e) => e.scrollWidth <= e.clientWidth || getComputedStyle(e).display === 'inline'));
            });
          }
          if (want('usage-heavy')) {
            await snap('usage-heavy', async () => {
              await waitFor(async () => { await heavy(); return document.querySelector('[data-t="usage-group:model"]'); });
              document.querySelector('[data-t="usage-group:model"]')?.click();
              await waitFor(async () => { await heavy(); return document.querySelector('[data-t="usage-expand-rows"]'); });
              await sleep(260);
              await heavy();
            });
          }
        }
        if (wantAny('offer-list', 'routes')) {
          document.querySelector('[data-t="nav:prov"]').click();
          if (want('offer-list')) {
            // The list of offered models: it ends at its last model, whether its own limit or the window cuts it short.
            const offer = () => document.querySelector('[data-slot="select-content"]');
            const offerBox = () => offer()?.querySelector('[data-slot="scroll-area-viewport"]');
            const offers = (n) => settled({
              ...richState,
              vendors: [{ ...quotedVendors[0], models: Array.from({ length: n }, (_, i) => ({ ...quotedVendors[0].models[0], id: `offer-${i}`, name: `Model ${i + 1}`, on: true })) }, ...quotedVendors.slice(1)],
            }, async () => {
              if (!offer()) {
                document.querySelector(`[data-t="offer:${quotedVendors[0].id}"]`)?.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 0 }));
                await sleep(300);
              }
              return offer()?.querySelectorAll('[role="option"]').length === n;
            });
            const edgeOf = () => document.getElementById('win')?.getBoundingClientRect().bottom ?? window.innerHeight;
            const reachesEnd = (name, bar) => expect(() => {
              const [popup, last] = [offer(), [...offer().querySelectorAll('[role="option"]')].at(-1)].map((e) => e.getBoundingClientRect());
              return `${name}: scrolls to its last model ${bar ? 'with' : 'without'} a thumb (top ${offerBox().scrollTop}, last ${last.bottom}, popup ${popup.bottom}, window ${edgeOf()}, thumb ${Boolean(barOf(offerBox()))})`;
            }, () => {
              const box = offerBox();
              if (!box) return false;
              box.scrollTop = 1e4;
              const [popup, last] = [offer(), [...offer().querySelectorAll('[role="option"]')].at(-1)].map((e) => e.getBoundingClientRect());
              return box.scrollTop > 0 && last.bottom <= popup.bottom && last.top >= popup.top && popup.bottom <= edgeOf() && Boolean(barOf(box)) === bar;
            });
            await snap('offer-list', async () => {
              // In a low window the space that is left is the limit, and not the height the list asks for.
              // Lists keep inside `#win` when there is one, so a low one stands in for such a window.
              const win = Object.assign(document.createElement('div'), { id: 'win' });
              win.style.cssText = 'position: fixed; inset: 0 0 auto; height: 300px; pointer-events: none;';
              document.body.append(win);
              for (const n of [7, 8, 16]) {
                await offers(n);
                await reachesEnd(`offer-list of ${n} in a low window`, n >= 8);
              }
              win.remove();
              await offers(16);
              await reachesEnd('offer-list of 16', true);
            });
          }
          if (want('routes')) {
            await snap('routes', async () => {
              await waitFor(async () => { await rich(); return document.querySelector('[data-t="prov-sec:routes"]'); });
              // The bar names its tightest window in words, and the time under it has to be of that window.
              const said = () => document.querySelector(`[data-t="pconf:${quotedVendors[0].id}"]`)?.closest('.unit').querySelector('[data-t="quota-reset"]')?.textContent;
              await expect(() => `vendors: the 5小时 window resets at ${said()}`, () => said()?.endsWith(`${new Date(soon).toTimeString().slice(0, 5)} 重置`));
              document.querySelector('[data-t="prov-sec:routes"]')?.click();
              await sleep(340);
              await rich();
            });
          }
        }
        if (want('settings')) {
          document.querySelector('[data-t="nav:set"]').click();
          await snap('settings', async () => {
            await waitFor(async () => { await rich(); return document.querySelector('[data-t="set-sec:plugins"]'); });
            await sleep(240);
            await rich();
          });
        }
        const setSec = (name) => document.querySelector(`[data-t="set-sec:${name}"]`);
        if (want('settings-network')) {
          if (!setSec('general')) {
            document.querySelector('[data-t="nav:set"]').click();
            await waitFor(() => setSec('general'));
          }
          await snap('settings-network', async () => {
            const state = { ...richState, network: { ...(now.network ?? {}), defaultTarget: 'system', noProxy: '127.0.0.1,localhost,*.internal.example.com', proxies: [], effectiveSource: 'system', effectiveProxy: 'http://127.0.0.1:7890', testing: false, testResult: null } };
            await settled(state, () => setSec('network'));
            setSec('network').click();
            await settled(state, () => document.querySelector('main').innerText.includes('127.0.0.1:7890'));
            const list = () => document.querySelector('[data-t="no-proxy"]');
            await expect(() => `settings-network: 3 chips (${list()?.querySelectorAll('li').length})`, () => list().querySelectorAll('li').length === 3);
            document.querySelector('[data-t="net-no-proxy-edit"]').click();
            await expect(() => 'settings-network: the list is edited in place', () => list().querySelector('[data-t="net-no-proxy"]')?.value.includes('*.internal.example.com') && !list().querySelector('li'));
            list().querySelector('button').click();
            document.querySelector('[data-t="net-mode:direct"]').click();
            await expect(() => 'settings-network: no list for a direct connection', () => !list());
            document.querySelector('[data-t="net-mode:system"]').click();
            await expect(() => 'settings-network: the list is back', () => list()?.querySelectorAll('li').length === 3);
          });
        }
        if (want('settings-sync')) {
          if (!setSec('general')) {
            document.querySelector('[data-t="nav:set"]').click();
            await waitFor(() => setSec('general'));
          }
          await snap('settings-sync', async () => {
            const state = { ...richState, sync: { enabled: true, gitAvailable: true, remoteUrl: 'github.com/example/zenpie-sync', branch: 'main', localAhead: 2, remoteAhead: 1, conflicts: 0 },
              workspace: { ...now.workspace, servers: [{ id: 'n1', name: 'Mac Studio', inferenceUrl: 'http://192.168.1.20:3625', adminUrl: 'http://192.168.1.20:3626', latencyMs: 12, online: true }] } };
            await settled(state, () => setSec('sync'));
            setSec('sync').click();
            await settled(state, () => document.querySelector('main').innerText.includes('Mac Studio'));
          });
        }
      }

      // 9-10. This machine without a gateway, both halves of the app with a new version, and English copies
      if (wantAny(
        'gateway-missing', 'settings-local', 'settings-update', 'settings-policy',
        'settings-update-en', 'settings-local-en', 'gateway-missing-en', 'found-agents-en', 'usage-en',
      )) {
        const without = (status, error = null) => ({ ...now, agents: [], newAgents: [], service: 'stopped', workspace: { ...now.workspace, localGateway: { status, path: null, error } } });
        const installs = () => [...document.querySelectorAll('[data-t="install-local-gateway"], [data-t="set-install-gateway"]')];
        const tone = () => document.querySelector('main [data-notice]')?.getAttribute('data-notice');
        const part = (state, more) => ({ currentVersion: '0.4.0-rc.1', state, availableVersion: null, readyVersion: null, notesUrl: null, error: null, autoDisabled: false, downloadedBytes: 0, totalBytes: null, ...more });
        // Ranked like `ota_state_priority` in snapshot/extra.rs.
        const rank = (half) => ['idle', 'up_to_date', 'failed', 'checking', 'available', 'downloading', 'ready', 'applying'].indexOf(half.state);
        const update = (gui, gateway) => ({ ...now, ota: { ...(rank(gateway) > rank(gui) ? gateway : gui), gui, gateway, prefs: now.ota.prefs } });
        const offered = { availableVersion: '0.4.1', notesUrl: 'https://example.com/notes' };
        const otaButtons = () => [...document.querySelectorAll('[data-t^="ota-action"], [data-t="ota-check"], [data-t^="ota-channel:"]')];
        const off = (b) => b.disabled || b.hasAttribute('data-disabled');
        // A press holds its place on the page for a moment, so the scroll waits for that.
        const showUpdates = async () => {
          await sleep(800);
          document.querySelector('[data-t="maintenance"]').scrollIntoView({ block: 'end' });
          await sleep(200);
        };
        const english = (state) => ({ ...state, prefs: { ...state.prefs, locale: 'en-US', resolvedLocale: 'en-US' } });
        const says = (text) => () => document.querySelector('main').innerText.includes(text);

        if (want('gateway-missing')) {
          document.querySelector('[data-t="nav:agents"]').click();
          await snap('gateway-missing', async () => {
            await settled(without('install_failed', '下载超时'), () => installs().length > 0);
            await expect(() => `gateway-missing: a failed install is an error (${tone()})`, () => tone() === 'danger');
            await settled(without('installing'), () => installs().length > 0);
            await expect(() => 'gateway-missing: an install that runs says so', () => document.querySelector('main [data-notice]').innerText.includes('正在安装本机 ZenPie 网关服务') && installs()[0].getAttribute('aria-label') === '安装本机网关');
            await settled(without('not_installed'), () => installs().length > 0);
            await expect(() => `gateway-missing: a missing gateway is guidance (${tone()})`, () => tone() === 'muted');
          });
        }
        let inSettingsGeneral = false;
        const enterSettingsGeneral = async () => {
          if (inSettingsGeneral) return;
          document.querySelector('[data-t="nav:set"]').click();
          await waitFor(() => document.querySelector('[data-t="set-sec:general"]'));
          document.querySelector('[data-t="set-sec:general"]').click();
          inSettingsGeneral = true;
        };
        if (want('settings-local')) {
          document.querySelector('[data-t="nav:set"]').click();
          await snap('settings-local', async () => {
            await settled(without('not_installed'), () => document.querySelector('[data-t="set-sec:general"]'));
            document.querySelector('[data-t="set-sec:general"]').click();
            inSettingsGeneral = true;
            await waitFor(() => document.querySelector('[data-t="set-install-gateway"]'));
            await sleep(400);
            await expect(() => `settings-local: one install button (${installs().length})`, () => installs().length === 1);
            for (const t of ['set-cli', 'set-cache', 'set-restart']) await expect(() => `settings-local: ${t} is off without a gateway`, () => document.querySelector(`[data-t="${t}"]`).disabled);
            await expect(() => 'settings-local: no 二进制 or 本地网关', () => !/二进制|本地网关/.test(document.body.innerText));
          });
        }
        if (want('settings-update')) {
          await enterSettingsGeneral();
          await snap('settings-update', async () => {
            // The state of both together says `ready` while one half still downloads or restarts.
            const ready = part('ready', { ...offered, readyVersion: '0.4.1' });
            await settled(update(ready, part('available', offered)), () => document.querySelector('[data-t="ota-action-gateway"]'));
            // The channel is behind the policy, which rests folded at the end of the update card.
            const policy = () => document.querySelector('[data-t="fold:update-policy"]');
            await expect(() => 'settings-update: the policy rests folded', () => policy().getAttribute('aria-expanded') === 'false' && Boolean(policy().closest('[data-t="update-status"]')));
            policy().click();
            await waitFor(() => document.querySelector('[data-t^="ota-channel:"]'));
            await expect(() => `settings-update: nothing runs, still off: ${otaButtons().filter(off).map((b) => b.dataset.t)}`, () => otaButtons().length === 6 && !otaButtons().some(off));
            for (const busy of ['downloading', 'applying']) {
              for (const [half, state] of [['gui', update(part(busy, offered), ready)], ['gateway', update(ready, part(busy, offered))]]) {
                const saysText = { downloading: '正在下载 v0.4.1', applying: '正在重启更新' }[busy];
                await settled(state, () => document.body.innerText.includes(saysText));
                await expect(() => `settings-update: ${half} ${busy}, still enabled: ${otaButtons().filter((b) => !off(b)).map((b) => b.dataset.t)}`,
                  () => document.body.innerText.includes(saysText) && otaButtons().length === 5 && otaButtons().every(off));
              }
            }
            await settled(update(part('available', offered), part('available', offered)), () => otaButtons().length === 6);
            policy().click();
            await sleep(200);
            await expect(() => 'settings-update: each half has its own download', () => ['gui', 'gateway'].every((half) => document.querySelector(`[data-t="ota-action-${half}"]`)));
            await showUpdates();
          });
        }
        if (want('settings-policy')) {
          await enterSettingsGeneral();
          await snap('settings-policy', async () => {
            await settled(update(part('available', offered), part('available', offered)), () => otaButtons().length === 6);
            document.querySelector('[data-t="fold:update-policy"]').click();
            await expect(() => 'settings-policy: the policy opens inside the card', () => document.querySelector('.card-fold').offsetHeight > 200);
            await showUpdates();
          });
          document.querySelector('[data-t="fold:update-policy"]').click();
        }
        if (want('settings-update-en')) {
          await enterSettingsGeneral();
          await snap('settings-update-en', async () => {
            await settled(english(update(part('available', offered), part('available', offered))), says('Check for Updates'));
            await showUpdates();
          });
        }
        if (want('settings-local-en')) {
          await enterSettingsGeneral();
          await snap('settings-local-en', async () => {
            await settled(english(without('not_installed')), says('Install Local Gateway'));
            for (const text of ['Local ZenPie gateway not found', 'Available after the local gateway is installed', 'Install the local gateway to clear the cache or restart the service']) {
              await expect(() => `settings-local-en: "${text}" is missing`, says(text));
            }
          });
        }
        if (wantAny('gateway-missing-en', 'found-agents-en')) {
          document.querySelector('[data-t="nav:agents"]').click();
          if (want('gateway-missing-en')) {
            await snap('gateway-missing-en', async () => {
              await settled(english(without('not_installed')), says('Install it to manage agents on this machine'));
            });
          }
          if (want('found-agents-en')) {
            await snap('found-agents-en', async () => {
              await settled(english(some), strip);
              await expect(() => `found-agents-en: ${strip().innerText}`, () => strip().innerText.startsWith('Available locally') && addAll().innerText.includes('+6 more & add') && strip().offsetHeight <= 56);
            });
          }
        }
        if (want('usage-en')) {
          document.querySelector('[data-t="nav:use"]').click();
          await snap('usage-en', async () => {
            await settled(english(richState), () => document.querySelector('[data-t="remote-quota:n1"]'));
            const texts = () => [...document.querySelectorAll('[data-t="remote-quota:n1"] [data-t="quota-reset"]')].map((e) => e.textContent);
            await expect(() => `usage-en: ${texts()}`, () => /^Resets (tomorrow, )?\d\d:\d\d$/.test(texts()[0]) && /^Resets [A-Z][a-z]{2} \d+, \d\d:\d\d$/.test(texts()[1]));
          });
        }
      }

      // 11. In-place responsive breakpoint audits (860x520 minimum window & 1024x720 medium breakpoint)
      if (wantAny('responsive-860', 'responsive-1024')) {
        const responsiveStart = performance.now();
        const englishState = (state) => ({ ...state, prefs: { ...state.prefs, locale: 'en-US', resolvedLocale: 'en-US' } });
        const zhState = (state) => ({ ...state, prefs: { ...state.prefs, locale: 'zh-CN', resolvedLocale: 'zh-CN' } });
        const isVis = (el) => {
          if (!el || el.closest('[inert], [aria-hidden="true"]')) return false;
          const st = getComputedStyle(el);
          if (st.display === 'none' || st.visibility === 'hidden' || parseFloat(st.opacity) === 0) return false;
          const r = el.getBoundingClientRect();
          return r.width > 0 && r.height > 0;
        };
        const rectsOverlap = (a, b, tol = 1) =>
          a.width > 0 && a.height > 0 && b.width > 0 && b.height > 0 &&
          a.left < b.right - tol && a.right > b.left + tol &&
          a.top < b.bottom - tol && a.bottom > b.top + tol;
        const textLineCount = (el) => {
          const range = document.createRange();
          range.selectNodeContents(el);
          const rects = [...range.getClientRects()].filter((r) => r.width > 0.5 && r.height > 0.5);
          if (rects.length <= 1) return rects.length;
          const rows = [];
          for (const r of rects) {
            if (!rows.some((y) => Math.abs(y - r.top) < 4)) rows.push(r.top);
          }
          return rows.length;
        };
        const pushViolation = (msg) => report.domViolations.push(msg);

        const setViewport = async (width, height) => {
          await call('verify_set_size', { width, height });
          await waitFor(
            () => Math.abs(window.innerWidth - width) <= 2 && Math.abs(window.innerHeight - height) <= 2,
            5000,
          ).catch(() => {
            throw new Error(`timeout resizing viewport to ${width}x${height} (got ${window.innerWidth}x${window.innerHeight})`);
          });
          await raf2();
        };

        const applyFast = async (payload, ready, label = 'applyFast') => {
          await emitShowcase(payload);
          await raf2();
          if (!ready()) {
            await waitFor(async () => {
              await emitShowcase(payload);
              await raf2();
              return ready();
            }, 5000).catch(() => {
              throw new Error(`timeout in ${label}`);
            });
          }
        };

        const openTabFast = async (tabKey, payload, ready, label = tabKey, settleMs = 0) => {
          const nav = document.querySelector(`[data-t="nav:${tabKey}"]`);
          if (!nav) {
            pushViolation(`responsive: missing nav:${tabKey}`);
            return false;
          }
          nav.click();
          if (settleMs > 0) await sleep(settleMs);
          await emitShowcase(payload);
          await raf2();
          if (!ready()) {
            await waitFor(async () => {
              await emitShowcase(payload);
              await raf2();
              return ready();
            }, 5000).catch(() => {
              throw new Error(`timeout opening tab ${label}`);
            });
          }
          return true;
        };

        const auditShell = (label) => {
          auditDom(label);
          const main = document.querySelector('main');
          if (!main) {
            pushViolation(`${label}: missing <main>`);
            return;
          }
          const mainRect = main.getBoundingClientRect();
          if (main.scrollWidth > main.clientWidth + 1 || mainRect.right > window.innerWidth + 1) {
            pushViolation(`${label}: main horizontal overflow (scrollWidth=${main.scrollWidth}, clientWidth=${main.clientWidth}, right=${Math.round(mainRect.right)}/${window.innerWidth})`);
          }
          const sc = scroller();
          if (sc && sc.scrollWidth > sc.clientWidth + 1) {
            pushViolation(`${label}: primary scroller horizontal overflow (${sc.scrollWidth} > ${sc.clientWidth})`);
          }
          const header = document.querySelector('header[data-tauri-drag-region]');
          if (header) {
            const hRect = header.getBoundingClientRect();
            if (header.scrollWidth > header.clientWidth + 1 || hRect.right > window.innerWidth + 1) {
              pushViolation(`${label}: header horizontal overflow (${header.scrollWidth} > ${header.clientWidth})`);
            }
            const hKids = [...header.children].filter(isVis);
            for (let i = 0; i < hKids.length; i++) {
              const r = hKids[i].getBoundingClientRect();
              if (r.right > hRect.right + 1 || hKids[i].scrollWidth > hKids[i].clientWidth + 1) {
                pushViolation(`${label}: header control clipped (${hKids[i].textContent?.trim().slice(0, 24)})`);
              }
              for (let j = i + 1; j < hKids.length; j++) {
                if (rectsOverlap(r, hKids[j].getBoundingClientRect())) {
                  pushViolation(`${label}: header controls overlap`);
                }
              }
            }
          }
          const rail = document.querySelector('[data-slot="nav-rail"]');
          if (rail) {
            const railRect = rail.getBoundingClientRect();
            for (const item of rail.querySelectorAll('[data-t^="nav:"]')) {
              if (!isVis(item)) continue;
              const r = item.getBoundingClientRect();
              if (r.right > railRect.right + 1 || item.scrollWidth > item.clientWidth + 1) {
                pushViolation(`${label}: nav item clipped (${item.dataset.t})`);
              }
            }
          }
        };

        const auditAddStrip = (label) => {
          const mainRect = document.querySelector('main').getBoundingClientRect();
          const st = strip();
          if (!st || !isVis(st)) {
            pushViolation(`${label}: AddStrip missing`);
            return;
          }
          const stRect = st.getBoundingClientRect();
          if (st.scrollWidth > st.clientWidth + 1 || stRect.right > mainRect.right + 1) {
            pushViolation(`${label}: AddStrip horizontal overflow (scrollWidth=${st.scrollWidth}, clientWidth=${st.clientWidth}, right=${Math.round(stRect.right)}/${Math.round(mainRect.right)})`);
          }
          const kids = [...st.children].filter(isVis);
          for (let i = 0; i < kids.length; i++) {
            const kr = kids[i].getBoundingClientRect();
            if (kr.left < stRect.left - 1 || kr.right > stRect.right + 1) {
              pushViolation(`${label}: AddStrip child overflows strip (${kids[i].dataset.t || kids[i].textContent?.trim().slice(0, 20)})`);
            }
            for (let j = i + 1; j < kids.length; j++) {
              if (rectsOverlap(kr, kids[j].getBoundingClientRect())) {
                pushViolation(`${label}: AddStrip children overlap (${kids[i].dataset.t || 'label'} vs ${kids[j].dataset.t || 'label'})`);
              }
            }
          }
          const titleSpan = kids.find((el) => el.tagName === 'SPAN');
          if (titleSpan) {
            const tr = titleSpan.getBoundingClientRect();
            if (titleSpan.scrollWidth > titleSpan.clientWidth + 1 || tr.height > 24) {
              pushViolation(`${label}: AddStrip label squeezed/wrapped (${Math.round(tr.width)}x${Math.round(tr.height)})`);
            }
          }
          const capsules = [...st.querySelectorAll('[data-t^="add:"]')];
          if (capsules.length === 0) {
            pushViolation(`${label}: AddStrip has no capsules`);
          }
          for (const cap of capsules) {
            const capRect = cap.getBoundingClientRect();
            if (capRect.right > stRect.right + 1 || cap.scrollWidth > cap.clientWidth + 1) {
              pushViolation(`${label}: AddStrip capsule overflows (${cap.dataset.t})`);
            }
            const nameEl = cap.querySelector('span.truncate');
            if (nameEl) {
              const nr = nameEl.getBoundingClientRect();
              if (nr.width < 24 || nr.height > 24 || nameEl.scrollWidth > nameEl.clientWidth + 1) {
                pushViolation(`${label}: AddStrip capsule text squeezed (${cap.dataset.t}: ${Math.round(nr.width)}x${Math.round(nr.height)}, scroll=${nameEl.scrollWidth})`);
              }
            }
            const parts = [...cap.children].filter(isVis);
            for (let i = 0; i < parts.length; i++) {
              const pr = parts[i].getBoundingClientRect();
              if (pr.right > capRect.right + 1) {
                pushViolation(`${label}: AddStrip capsule child clipped (${cap.dataset.t})`);
              }
              for (let j = i + 1; j < parts.length; j++) {
                if (rectsOverlap(pr, parts[j].getBoundingClientRect())) {
                  pushViolation(`${label}: AddStrip capsule internals overlap (${cap.dataset.t})`);
                }
              }
            }
          }
          const moreBtn = addAll();
          if (moreBtn) {
            const mr = moreBtn.getBoundingClientRect();
            if (mr.right > stRect.right + 1 || moreBtn.scrollWidth > moreBtn.clientWidth + 1 || mr.height > 36) {
              pushViolation(`${label}: AddStrip more button clipped/wrapped (${Math.round(mr.width)}x${Math.round(mr.height)})`);
            }
          }
          for (const unit of document.querySelectorAll('main .unit')) {
            if (!isVis(unit)) continue;
            const ur = unit.getBoundingClientRect();
            if (unit.scrollWidth > unit.clientWidth + 1 || ur.right > mainRect.right + 1) {
              pushViolation(`${label}: agent row overflows (${unit.scrollWidth} > ${unit.clientWidth})`);
            }
            if (window.innerWidth <= 940) {
              const extra = unit.querySelector('.unit-extra');
              if (extra && getComputedStyle(extra).display !== 'none') {
                pushViolation(`${label}: .unit-extra still visible at ${window.innerWidth}px`);
              }
            }
            const cells = [...unit.children].filter((el) => el.tagName !== 'CANVAS' && isVis(el));
            for (let i = 0; i < cells.length; i++) {
              const cr = cells[i].getBoundingClientRect();
              for (let j = i + 1; j < cells.length; j++) {
                if (rectsOverlap(cr, cells[j].getBoundingClientRect())) {
                  pushViolation(`${label}: agent row columns overlap`);
                }
              }
            }
          }
        };

        const auditDrawer = (label) => {
          const panelEl = document.querySelector('[data-panel]');
          if (!panelEl || !isVis(panelEl)) {
            pushViolation(`${label}: drawer did not open`);
            return;
          }
          const pr = panelEl.getBoundingClientRect();
          if (pr.left < -1 || pr.right > window.innerWidth + 1 || pr.bottom > window.innerHeight + 1) {
            pushViolation(`${label}: drawer outside viewport (${Math.round(pr.left)}..${Math.round(pr.right)} / ${window.innerWidth})`);
          }
          const body = panelEl.querySelector('.drawer-body');
          if (body && body.scrollWidth > body.clientWidth + 1) {
            pushViolation(`${label}: drawer body horizontal overflow (${body.scrollWidth} > ${body.clientWidth})`);
          }
          const vp = panelEl.querySelector('[data-slot="scroll-area-viewport"]');
          if (vp && vp.scrollWidth > vp.clientWidth + 1) {
            pushViolation(`${label}: drawer viewport horizontal overflow (${vp.scrollWidth} > ${vp.clientWidth})`);
          }
          const titleEl = document.getElementById('drawer-title');
          const closeBtn = panelEl.querySelector('[data-t="close"]');
          if (titleEl && closeBtn && isVis(titleEl) && isVis(closeBtn)) {
            const tr = titleEl.getBoundingClientRect();
            const cr = closeBtn.getBoundingClientRect();
            if (rectsOverlap(tr, cr)) {
              pushViolation(`${label}: drawer title overlaps close button`);
            }
            if (tr.right > pr.right + 1) {
              pushViolation(`${label}: drawer title overflows drawer`);
            }
          }
        };

        const auditQuotaCards = (label) => {
          const mainRect = document.querySelector('main').getBoundingClientRect();
          const remoteCard = document.querySelector('main [data-t^="remote-quota:"]');
          const grid = remoteCard?.parentElement;
          const cards = grid ? [...grid.children].filter(isVis) : [];
          if (cards.length < 2) {
            pushViolation(`${label}: expected >= 2 QuotaCards, found ${cards.length}`);
            return;
          }
          for (const [idx, card] of cards.entries()) {
            const tag = card.dataset.t || `local-quota-${idx}`;
            const cr = card.getBoundingClientRect();
            if (cr.right > mainRect.right + 1 || card.scrollWidth > card.clientWidth + 1) {
              pushViolation(`${label}: QuotaCard ${tag} overflows (${card.scrollWidth} > ${card.clientWidth})`);
            }
            // Check every reset time and its multi-window row siblings.
            const resets = [...card.querySelectorAll('[data-t="quota-reset"]')].filter(isVis);
            for (const reset of resets) {
              const rr = reset.getBoundingClientRect();
              const rText = reset.textContent?.trim() || '';
              if (rr.left < cr.left - 1 || rr.right > cr.right + 1) {
                pushViolation(`${label}: QuotaCard ${tag} reset "${rText}" outside card (${Math.round(rr.right)} > ${Math.round(cr.right)})`);
              }
              if (reset.scrollWidth > reset.clientWidth + 1) {
                pushViolation(`${label}: QuotaCard ${tag} reset "${rText}" truncated (${reset.scrollWidth} > ${reset.clientWidth})`);
              }
              if (rr.height > 22 || textLineCount(reset) > 1) {
                pushViolation(`${label}: QuotaCard ${tag} reset "${rText}" wrapped (${Math.round(rr.height)}px, lines=${textLineCount(reset)})`);
              }
              // Multi-window row: reset sits beside window name + progress meter/percentage.
              const labelGroup = reset.parentElement;
              const winRow = labelGroup?.parentElement;
              if (labelGroup && winRow && labelGroup.tagName === 'SPAN' && winRow.children.length >= 2) {
                const nameEl = [...labelGroup.children].find((el) => el !== reset && isVis(el));
                const meterBox = [...winRow.children].find((el) => el !== labelGroup && isVis(el));
                if (nameEl) {
                  const nr = nameEl.getBoundingClientRect();
                  const nText = nameEl.textContent?.trim() || '';
                  if (nr.width < 16 || nameEl.scrollWidth > nameEl.clientWidth + 1) {
                    pushViolation(`${label}: QuotaCard ${tag} window "${nText}" squeezed/truncated (${nameEl.scrollWidth} > ${nameEl.clientWidth}, w=${Math.round(nr.width)})`);
                  }
                  if (nr.height > 22 || textLineCount(nameEl) > 1) {
                    pushViolation(`${label}: QuotaCard ${tag} window "${nText}" wrapped (${Math.round(nr.height)}px)`);
                  }
                  if (rectsOverlap(nr, rr)) {
                    pushViolation(`${label}: QuotaCard ${tag} window "${nText}" overlaps reset "${rText}"`);
                  }
                }
                if (meterBox) {
                  const mr = meterBox.getBoundingClientRect();
                  if (mr.right > cr.right + 1) {
                    pushViolation(`${label}: QuotaCard ${tag} meter overflows card`);
                  }
                  if (rectsOverlap(rr, mr)) {
                    pushViolation(`${label}: QuotaCard ${tag} reset "${rText}" overlaps meter`);
                  }
                  if (nameEl && rectsOverlap(nameEl.getBoundingClientRect(), mr)) {
                    pushViolation(`${label}: QuotaCard ${tag} window overlaps meter`);
                  }
                }
              }
            }
            // Check all visible leaf text nodes fit inside the card.
            for (const el of card.querySelectorAll('span, div')) {
              if (!isVis(el)) continue;
              const hasDirectText = [...el.childNodes].some((n) => n.nodeType === 3 && n.textContent?.trim());
              if (!hasDirectText) continue;
              const br = el.getBoundingClientRect();
              if (br.right > cr.right + 1 || br.width <= 8) {
                pushViolation(`${label}: QuotaCard ${tag} text "${el.textContent?.trim().slice(0, 24)}" does not fit card`);
              }
            }
          }
        };

        const auditAllTabs = async (bpLabel, agentsState, pageState, useSettleMs = 160) => {
          await openTabFast('agents', agentsState, () => document.querySelector('[data-t="add-strip"]'), `${bpLabel}:agents`);
          auditShell(`${bpLabel}:agents`);
          auditAddStrip(`${bpLabel}:agents`);

          await openTabFast('ext', pageState, () => document.querySelector('[data-t="addext"]'), `${bpLabel}:ext`);
          auditShell(`${bpLabel}:ext`);

          await openTabFast('prov', pageState, () => document.querySelector('[data-t="addprov"], [data-t="prov-sec:vendors"]'), `${bpLabel}:prov`);
          if (!document.querySelector('[data-t="addprov"]')) {
            document.querySelector('[data-t="prov-sec:vendors"]')?.click();
            await waitFor(async () => {
              await raf2();
              return document.querySelector('[data-t="addprov"]');
            }, 5000).catch(() => {
              throw new Error(`timeout switching ${bpLabel}:prov to vendors view`);
            });
          }
          auditShell(`${bpLabel}:prov`);

          await openTabFast('live', pageState, () => document.querySelector('[data-t="trace:tr-1"]'), `${bpLabel}:live`);
          auditShell(`${bpLabel}:live`);

          await openTabFast('set', pageState, () => document.querySelector('[data-t="set-sec:general"]'), `${bpLabel}:set`);
          auditShell(`${bpLabel}:set`);

          await openTabFast('use', pageState, () => document.querySelector('[data-t="remote-quota:n1"]'), `${bpLabel}:use`, useSettleMs);
          auditShell(`${bpLabel}:use`);
          auditQuotaCards(`${bpLabel}:use`);
        };

        still.disabled = false;
        try {
          if (want('responsive-860')) {
            await setViewport(860, 520);
            await auditAllTabs('bp-860', zhState(some), zhState(richState));

            // Check English AddStrip at 860x520 as well.
            await openTabFast('agents', englishState(some), () => strip()?.innerText.startsWith('Available locally'), 'bp-860:agents-en');
            auditShell('bp-860:agents-en');
            auditAddStrip('bp-860:agents-en');

            // Return to Chinese AgentsPage, verify modeless drawer at 860x520, then capture clean narrow shot.
            await applyFast(zhState(some), () => strip()?.innerText.startsWith('本机可用'), 'bp-860:agents-zh');
            const confBtn = document.querySelector('[data-t^="conf:"]');
            if (confBtn) {
              confBtn.click();
              await waitFor(() => document.querySelector('[data-panel="agent"]'), 5000);
              await raf2();
              auditDrawer('bp-860:agent-drawer');
              document.querySelector('[data-panel="agent"] [data-t="close"]')?.click();
              await waitFor(() => !document.querySelector('[data-panel]'), 5000);
              await raf2();
            }
            if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
            await raf2();
            await shoot('responsive-860');
            report.steps.push('responsive-860');
          }

          if (want('responsive-1024')) {
            await setViewport(1024, 720);
            // Wait briefly on UsagePage for its mount `usage_load` RPC to settle before capturing.
            await auditAllTabs('bp-1024', zhState(some), zhState(richState), 200);
            if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
            await emitShowcase(zhState(richState));
            await raf2();
            await shoot('responsive-1024');
            if (!document.querySelector('[data-t="remote-quota:n1"]')) {
              pushViolation('bp-1024:use: showcase state was overwritten during capture');
            }
            report.steps.push('responsive-1024');

            await applyFast(
              englishState(richState),
              () => [...document.querySelectorAll('[data-t="remote-quota:n1"] [data-t="quota-reset"]')].some((e) => e.textContent?.startsWith('Resets')),
              'bp-1024:use-en',
            );
            auditShell('bp-1024:use-en');
            auditQuotaCards('bp-1024:use-en');
          }
        } finally {
          await setViewport(1200, 800);
          settle();
        }
        report.responsiveMs = Math.round(performance.now() - responsiveStart);
      }

      const finalScroller = scroller();
      if (finalScroller) {
        report.scrollbar = { innerWidth, room: finalScroller.offsetWidth - finalScroller.clientWidth };
      }
    }

    report.ok = report.domViolations.length === 0;
  } catch (err) {
    report.ok = false;
    report.error = String(err);
  }
  await call('verify_write_json', { name: `report-${theme}.json`, data: report });
  await call('verify_exit');
})();
"""


class RUsageV4(ctypes.Structure):
    _fields_ = [
        ('ri_uuid', ctypes.c_uint8 * 16),
        ('ri_user_time', ctypes.c_uint64), ('ri_system_time', ctypes.c_uint64),
        ('ri_pkg_idle_wkups', ctypes.c_uint64), ('ri_interrupt_wkups', ctypes.c_uint64),
        ('ri_pageins', ctypes.c_uint64), ('ri_wired_size', ctypes.c_uint64),
        ('ri_resident_size', ctypes.c_uint64), ('ri_phys_footprint', ctypes.c_uint64),
        ('ri_proc_start_abstime', ctypes.c_uint64), ('ri_proc_exit_abstime', ctypes.c_uint64),
        ('ri_child_user_time', ctypes.c_uint64), ('ri_child_system_time', ctypes.c_uint64),
        ('ri_child_pkg_idle_wkups', ctypes.c_uint64), ('ri_child_interrupt_wkups', ctypes.c_uint64),
        ('ri_child_pageins', ctypes.c_uint64), ('ri_child_elapsed_abstime', ctypes.c_uint64),
        ('ri_diskio_bytesread', ctypes.c_uint64), ('ri_diskio_byteswritten', ctypes.c_uint64),
        ('ri_cpu_time_qos_default', ctypes.c_uint64), ('ri_cpu_time_qos_maintenance', ctypes.c_uint64),
        ('ri_cpu_time_qos_background', ctypes.c_uint64), ('ri_cpu_time_qos_utility', ctypes.c_uint64),
        ('ri_cpu_time_qos_legacy', ctypes.c_uint64), ('ri_cpu_time_qos_user_initiated', ctypes.c_uint64),
        ('ri_cpu_time_qos_user_interactive', ctypes.c_uint64),
        ('ri_billed_system_time', ctypes.c_uint64), ('ri_serviced_system_time', ctypes.c_uint64),
        ('ri_logical_writes', ctypes.c_uint64), ('ri_lifetime_max_phys_footprint', ctypes.c_uint64),
        ('ri_instructions', ctypes.c_uint64), ('ri_cycles', ctypes.c_uint64),
        ('ri_billed_energy', ctypes.c_uint64), ('ri_serviced_energy', ctypes.c_uint64),
        ('ri_interval_max_phys_footprint', ctypes.c_uint64), ('ri_runnable_time', ctypes.c_uint64),
    ]


def phys_mb(pid: int) -> float:
    libc = ctypes.CDLL('/usr/lib/libSystem.B.dylib')
    ru = RUsageV4()
    if libc.proc_pid_rusage(pid, 4, ctypes.byref(ru)) == 0:
        return ru.ri_phys_footprint / (1024 * 1024)
    return 0.0


def capture_tray_variant(ui_bin: str, out_path: pathlib.Path, theme: str, showcase: str) -> bool:
    env = os.environ.copy()
    env['ZENPIE_THEME'] = theme
    env['ZENPIE_TRAY_SCREENSHOT'] = str(out_path)
    if showcase:
        env['ZENPIE_TRAY_SHOWCASE'] = showcase
        env['ZENPIE_EXIT_AFTER_MS'] = '900'
    else:
        env.pop('ZENPIE_TRAY_SHOWCASE', None)
        env['ZENPIE_EXIT_AFTER_MS'] = '1800'
    proc = subprocess.Popen(
        [str(HERE / 'in-box.sh'), ui_bin, '--tray'],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    try:
        proc.communicate(timeout=15)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.communicate()
        return False
    return proc.returncode == 0 and out_path.is_file()


def run_tray(ui_bin: str, out_dir: pathlib.Path) -> dict:
    # 1. Real unmocked gateway tray run for authoritative C2 memory measurement (serial, zero interference).
    tray_png = out_dir / 'tray-native.png'
    env = os.environ.copy()
    env['ZENPIE_TRAY_SCREENSHOT'] = str(tray_png)
    env['ZENPIE_EXIT_AFTER_MS'] = '2200'
    proc = subprocess.Popen(
        [str(HERE / 'in-box.sh'), ui_bin, '--tray'],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    time.sleep(0.9)
    idle_mb = phys_mb(proc.pid)
    time.sleep(0.8)
    open_mb = phys_mb(proc.pid)
    _, err = proc.communicate(timeout=15)

    # 2. Deterministic real AppKit Light/Dark + Break-UI Heavy + Idle captures under bounded concurrency.
    variants = {
        'light': ('tray-light.png', 'light', 'normal'),
        'dark': ('tray-dark.png', 'dark', 'normal'),
        'heavy_light': ('tray-heavy-light.png', 'light', 'heavy'),
        'heavy_dark': ('tray-heavy-dark.png', 'dark', 'heavy'),
        'idle_light': ('tray-idle-light.png', 'light', ''),
        'idle_dark': ('tray-idle-dark.png', 'dark', ''),
    }
    captured = {key: None for key in variants}
    with ThreadPoolExecutor(max_workers=3) as pool:
        futures = {
            pool.submit(capture_tray_variant, ui_bin, out_dir / fname, theme, mode): (key, fname)
            for key, (fname, theme, mode) in variants.items()
        }
        for future in as_completed(futures):
            key, fname = futures[future]
            captured[key] = fname if future.result() else None

    return {
        'exit': proc.returncode,
        'idle_mb': round(idle_mb, 2),
        'open_mb': round(open_mb, 2),
        'png': captured['light'] or (tray_png.name if tray_png.is_file() else None),
        'native': tray_png.name if tray_png.is_file() else None,
        'light': captured['light'],
        'dark': captured['dark'],
        'heavy_light': captured['heavy_light'],
        'heavy_dark': captured['heavy_dark'],
        'idle_light': captured['idle_light'],
        'idle_dark': captured['idle_dark'],
        'err': err.strip()[:200],
    }


def run_gui_theme(ui_bin: str, out_dir: pathlib.Path, script_path: pathlib.Path, theme: str, is_subset: bool = False) -> dict:
    timeout_secs = 60 if is_subset else 150
    env = os.environ.copy()
    env['ZENPIE_THEME'] = theme
    env['ZENPIE_NO_FOCUS'] = '1'
    env['ZENPIE_VERIFY_DIR'] = str(out_dir)
    env['ZENPIE_VERIFY_SCRIPT'] = str(script_path)
    env['ZENPIE_EXIT_AFTER_MS'] = str(timeout_secs * 1000)
    proc = subprocess.Popen(
        [str(HERE / 'in-box.sh'), ui_bin, '--gui'],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    host_mb = 0.0
    deadline = time.time() + timeout_secs + 5
    while proc.poll() is None and time.time() < deadline:
        cur = phys_mb(proc.pid)
        if cur > host_mb:
            host_mb = cur
        time.sleep(0.1 if is_subset else 0.25)
    if proc.poll() is None:
        proc.terminate()
    _, err = proc.communicate(timeout=10)
    rep_file = out_dir / f'report-{theme}.json'
    rep = json.loads(rep_file.read_text(encoding='utf-8')) if rep_file.is_file() else {'ok': False, 'error': 'no report'}
    rep['exit'] = proc.returncode
    rep['host_peak_mb'] = round(host_mb, 2)
    if err.strip():
        rep['stderr'] = err.strip()[:300]
    return rep


def main() -> int:
    if len(sys.argv) >= 2 and sys.argv[1] == '--validate-shots':
        try:
            resolve_shots(sys.argv[2:])
        except ValueError as err:
            print(err, file=sys.stderr)
            return 2
        return 0

    if len(sys.argv) < 3:
        print('usage: gallery.py <ui_bin> <out_dir> [shot...]', file=sys.stderr)
        return 2

    ui_bin = sys.argv[1]
    out_dir = pathlib.Path(sys.argv[2])
    requested = sys.argv[3:]
    try:
        selected_shots = resolve_shots(requested)
    except ValueError as err:
        print(err, file=sys.stderr)
        return 2

    is_subset = len(requested) > 0
    selected_ids = [shot_id for shot_id, _ in selected_shots]

    out_dir.mkdir(parents=True, exist_ok=True)
    # Wipe stale artifacts so failed/skipped captures never masquerade as fresh passes.
    for old in list(out_dir.glob('*.png')) + list(out_dir.glob('report-*.json')) + [out_dir / 'metrics.json']:
        if old.is_file():
            old.unlink()
    script_path = pathlib.Path(os.environ['LAB']) / 'tmp' / 'gallery_driver.js'
    icons = {5: 'cursor', 6: 'githubcopilot', 7: 'qwen-color'}
    given = {i: (ICONS / f'{name}.svg').read_text() for i, name in icons.items()}
    script_path.write_text(
        f'const ICONS = {json.dumps(given)};\n'
        f'const SELECTED_SHOTS = {json.dumps(selected_ids)};\n'
        f'{GALLERY_JS}',
        encoding='utf-8',
    )

    settings_path = pathlib.Path(os.environ['LAB']) / 'home/.claude/settings.json'
    before_settings = settings_path.read_text(encoding='utf-8') if settings_path.is_file() else ''

    light_res = run_gui_theme(ui_bin, out_dir, script_path, 'light', is_subset=is_subset)
    tray_res = None if is_subset else run_tray(ui_bin, out_dir)
    dark_res = run_gui_theme(ui_bin, out_dir, script_path, 'dark', is_subset=is_subset)

    # Wait for C2 WebKit XPC helpers to exit completely.
    # Full mode preserves the fixed 2.2s settle window; subset mode polls up to 2.2s for faster feedback.
    if is_subset:
        residual_webkit = 0
        deadline = time.time() + 2.2
        time.sleep(0.4)
        while True:
            wk = subprocess.run(['pgrep', '-f', 'com.apple.WebKit.*zenpie'], capture_output=True, text=True)
            residual_webkit = len([l for l in wk.stdout.splitlines() if l.strip()])
            if residual_webkit == 0 or time.time() >= deadline:
                break
            time.sleep(0.2)
    else:
        time.sleep(2.2)
        wk = subprocess.run(['pgrep', '-f', 'com.apple.WebKit.*zenpie'], capture_output=True, text=True)
        residual_webkit = len([l for l in wk.stdout.splitlines() if l.strip()])

    gates_failed = []
    for shot_id, _ in selected_shots:
        for theme in ('light', 'dark'):
            p = out_dir / f'{shot_id}-{theme}.png'
            if not p.is_file() or p.stat().st_size == 0:
                gates_failed.append(f'missing shot: {p.name}')
    if not light_res.get('ok'):
        gates_failed.append(f"light failed: {light_res.get('error') or light_res.get('domViolations')}")
    if not dark_res.get('ok'):
        gates_failed.append(f"dark failed: {dark_res.get('error') or dark_res.get('domViolations')}")
    if residual_webkit != 0:
        gates_failed.append(f'residual_webkit={residual_webkit} (expected 0)')

    if is_subset:
        metrics = {
            'mode': 'subset',
            'full_gate_passed': False,
            'requested_shots': selected_ids,
            'shots': selected_shots,
            'tray': {'skipped': True},
            'skipped_gates': ['tray', 'memory_budget', 'settings_changed', 'unselected_shots'],
            'light': light_res,
            'dark': dark_res,
            'residual_webkit': residual_webkit,
            'gates_failed': gates_failed,
        }
    else:
        serve_pid_raw = os.environ.get('ZENPIE_SERVE_PID', '').strip()
        serve_mb = round(phys_mb(int(serve_pid_raw)), 2) if serve_pid_raw.isdigit() else 0.0
        idle_total_mb = round(tray_res['idle_mb'] + serve_mb, 2)

        after_settings = settings_path.read_text(encoding='utf-8') if settings_path.is_file() else ''
        settings_changed = before_settings != after_settings

        if tray_res['exit'] != 0:
            gates_failed.append(f"tray exit={tray_res['exit']}")
        for key in ('native', 'light', 'dark', 'heavy_light', 'heavy_dark', 'idle_light', 'idle_dark'):
            fname = tray_res.get(key)
            if not fname or not (out_dir / fname).is_file() or (out_dir / fname).stat().st_size == 0:
                gates_failed.append(f'missing tray shot: {key}')
        if not settings_changed:
            gates_failed.append('settings_changed=False (expected True)')
        if tray_res['idle_mb'] > 35.0:
            gates_failed.append(f'tray.idle_mb={tray_res["idle_mb"]} > 35.0')
        strict_mem = os.environ.get('ZENPIE_MEM_STRICT') == '1' or '/release/' in ui_bin or '/dist/' in ui_bin
        if strict_mem and idle_total_mb > 35.0:
            gates_failed.append(f'idle_total_mb={idle_total_mb} > 35.0 (tray={tray_res["idle_mb"]}, serve={serve_mb})')
        elif not strict_mem and serve_mb > 80.0:
            gates_failed.append(f'debug serve_mb={serve_mb} > 80.0')

        metrics = {
            'mode': 'full',
            'full_gate_passed': len(gates_failed) == 0,
            'shots': SHOTS,
            'tray': tray_res,
            'serve_mb': serve_mb,
            'idle_total_mb': idle_total_mb,
            'light': light_res,
            'dark': dark_res,
            'settings_changed': settings_changed,
            'residual_webkit': residual_webkit,
            'gates_failed': gates_failed,
        }

    (out_dir / 'metrics.json').write_text(json.dumps(metrics, ensure_ascii=False, indent=2), encoding='utf-8')
    build(out_dir.parent)
    print(json.dumps(metrics, ensure_ascii=False, indent=2))
    if gates_failed:
        label = 'GALLERY SUBSET GATES FAILED:' if is_subset else 'GALLERY GATES FAILED:'
        print(label, '; '.join(gates_failed), file=sys.stderr)
        return 1
    if is_subset and os.environ.get('ZENPIE_GALLERY_WRAPPER') != '1':
        print(
            f"NOTE: subset gallery completed ({' '.join(selected_ids)}); "
            "run './scripts/dev.sh gallery' (no args) for full gate before review."
        )
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
