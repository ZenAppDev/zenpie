"""Capture Light/Dark Retina WKWebView screenshots + macOS native tray screenshot + E2E proof."""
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
    ('new-vendor', '添加供应商抽屉'),
    ('many-agents', '9 个 Agent'),
    ('many-ext', '9 个 Agent 的工具表'),
    ('many-drawer', '9 个 Agent 的工具抽屉'),
    ('live', '实时请求'),
    ('live-heavy', '实时请求 · 高并发与分页压力'),
    ('usage', '用量统计 · 零散时段'),
    ('usage-heavy', '用量统计 · 24 小时满载与多模型'),
    ('routes', '模型路由（供应商页）'),
    ('settings', '系统设置'),
]

ICONS = HERE.parent.parent / 'apps/desktop-ui/node_modules/@lobehub/icons-static-svg/icons'

GALLERY_JS = r"""
(async () => {
  const invoke = window.__TAURI_INTERNALS__.invoke;
  const call = (cmd, args = {}) => invoke('dispatch', { cmd, args });
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const raf2 = () => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  const waitFor = async (fn, ms = 12000) => {
    const end = Date.now() + ms;
    while (Date.now() < end) {
      const v = await fn();
      if (v) return v;
      await sleep(80);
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

  const snap = async (name, before) => {
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    await sleep(420);
    if (before) await before();
    await raf2();
    auditDom(name);
    await call('verify_capture_png', { name: `${name}-${theme}.png` });
    report.steps.push(name);
  };

  const theme = document.documentElement.classList.contains('dark') ? 'dark' : 'light';
  const report = { theme, steps: [], domViolations: [] };
  try {
    // 1. Wait for live agents from isolated gateway and ensure Claude Code is turned ON so the showcase shows live state
    await waitFor(() => document.querySelector('[data-t^="pw:"]'));
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    const pw = document.querySelector('[data-t^="pw:"]');
    if (pw.getAttribute('aria-checked') !== 'true') {
      pw.click();
      await sleep(250);
      const turnOn = document.querySelector('[data-t="turn-on"]');
      if (turnOn) turnOn.click();
      await waitFor(() => document.querySelector('[data-t^="pw:"]').getAttribute('aria-checked') === 'true');
      await waitFor(() => !document.querySelector('[data-panel]'));
      await sleep(450);
    }
    const confBtn = document.querySelector('[data-t^="conf:"]');
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    await sleep(250);
    await raf2();
    auditDom('agents');
    await call('verify_capture_png', { name: `agents-${theme}.png` });
    report.steps.push('agents');

    // 2. Open Agent drawer
    if (confBtn) {
      confBtn.click();
      await waitFor(() => document.querySelector('[data-panel="agent"]'));
      if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
      await sleep(280);
      await raf2();
      auditDom('agent-drawer');
      await call('verify_capture_png', { name: `agent-drawer-${theme}.png` });
      report.steps.push('agent-drawer');
    }

    // 3. Tools page, with the rules open, the add drawer and the kit drawer
    (await waitFor(() => document.querySelector('[data-t="nav:ext"]'))).click();
    const rules = await waitFor(() => document.querySelector('[data-t="item:rules:AGENTS.md"]'));
    await snap('ext');
    rules.click();
    await snap('ext-drawer');
    document.querySelector('[data-t="addext"]').click();
    await snap('ext-add');
    document.querySelector('[data-t="kit:new"]').click();
    await waitFor(() => document.querySelector('[data-panel="kit"]'));
    await sleep(280);
    await raf2();
    auditDom('kit-drawer');
    await call('verify_capture_png', { name: `kit-drawer-${theme}.png` });
    report.steps.push('kit-drawer');

    // 4. Switch to Vendors page
    const navProv = await waitFor(() => document.querySelector('[data-t="nav:prov"]'));
    navProv.click();
    await waitFor(() => document.querySelector('[data-t="addprov"]'));
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    await sleep(280);
    await raf2();
    auditDom('vendors');
    await call('verify_capture_png', { name: `vendors-${theme}.png` });
    report.steps.push('vendors');

    // 5. Open first vendor drawer if any
    const pconf = document.querySelector('[data-t^="pconf:"]');
    if (pconf) {
      pconf.click();
      await waitFor(() => document.querySelector('[data-panel="vendor"]'));
      if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
      await sleep(280);
      await raf2();
      auditDom('vendor-drawer');
      await call('verify_capture_png', { name: `vendor-drawer-${theme}.png` });
      report.steps.push('vendor-drawer');
    }

    // 6. Open Add Vendor drawer
    const addProv = document.querySelector('[data-t="addprov"]');
    if (addProv) {
      addProv.click();
      await waitFor(() => document.querySelector('[data-panel="new-vendor"]'));
      await sleep(280);
      await raf2();
      auditDom('new-vendor');
      await call('verify_capture_png', { name: `new-vendor-${theme}.png` });
      report.steps.push('new-vendor');
    }

    // 7. The same window with many agents and long names. Only the picture of the state is changed.
    const now = await call('get_snapshot');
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
    // Keep synthetic showcase payloads sticky against background backend snapshot pushes.
    let activeShowcase = null;
    let applyingShowcase = false;
    const showcaseCb = window.__TAURI_INTERNALS__.transformCallback((ev) => {
      if (!activeShowcase || applyingShowcase || ev?.payload?.__showcaseApplied) return;
      applyingShowcase = true;
      void invoke('plugin:event|emit', {
        event: 'zenpie:snapshot',
        payload: { ...activeShowcase, __showcaseApplied: true },
      }).finally(() => { applyingShowcase = false; });
    });
    await invoke('plugin:event|listen', { event: 'zenpie:snapshot', target: { kind: 'Any' }, handler: showcaseCb });
    const emitShowcase = async (payload) => {
      activeShowcase = payload;
      applyingShowcase = true;
      try {
        await invoke('plugin:event|emit', {
          event: 'zenpie:snapshot',
          payload: { ...payload, __showcaseApplied: true },
        });
      } finally {
        applyingShowcase = false;
      }
    };
    const many = () => emitShowcase({ ...now, agents, extensions });
    document.querySelector('[data-t="nav:agents"]').click();
    await snap('many-agents', async () => {
      const from = performance.now();
      await waitFor(async () => {
        await many();
        return document.querySelectorAll('.unit svg.pixel-svg').length >= names.length;
      });
      report.charactersMs = Math.round(performance.now() - from);
    });
    document.querySelector('[data-t="nav:ext"]').click();
    await many();
    await snap('many-ext', many);
    // A snapshot of the real state may have come in between and taken the place of this one.
    (await waitFor(async () => { await many(); return document.querySelector('[data-t="item:mcp:github"]'); })).click();
    await snap('many-drawer', many);

    // 8. Live, Usage, Fallback Routes (in Vendors), and Settings pages with rich showcase data
    const t0 = Date.now();
    const quotedVendors = now.vendors.map((v, i) => ({
      ...v,
      quota: v.quota ?? (i === 0
        ? {
            used: 22, remaining: 78, text: '剩余 78% · 5小时', plan: 'Max', balanceText: null,
            windows: [
              { name: '5小时', used: 22, remaining: 78, resetsAt: '3h后', aside: false },
              { name: '本周', used: 38, remaining: 62, resetsAt: '2d后', aside: false },
            ],
          }
        : {
            used: 41, remaining: 59, text: '剩余 59% · 本月', plan: 'Plus', balanceText: null,
            windows: [{ name: '本月', used: 41, remaining: 59, resetsAt: '12d后', aside: false }],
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
        toolCalls: i % 3 === 0 ? ['read_file'] : [],
        hopsCount: reroute ? 2 : 1,
        hops: reroute
          ? [
              { provider: 'OpenAI', model: heavyModels[i % 6].label, status: 429, latencyMs: 480, outcome: 'failed', detail: '限流回退' },
              { provider: 'OpenRouter', model: heavyModels[i % 6].label, status: 200, latencyMs: 3120, outcome: 'ok', detail: '自动接管' },
            ]
          : [{ provider: 'Anthropic', model: heavyModels[i % 6].label, status: fail ? 429 : 200, latencyMs: 2100, outcome: fail ? 'failed' : 'ok', detail: null }],
      };
    });
    const rich = () => emitShowcase({
        ...now,
        agents,
        vendors: quotedVendors,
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
            chain: 'claude → anthropic/claude-sonnet-4-6', toolCalls: ['read_file', 'edit_file'], hopsCount: 1,
            hops: [{ provider: 'Anthropic', model: 'claude-sonnet-4-6', status: 200, latencyMs: 4120, outcome: 'ok', detail: null }],
          },
          {
            requestId: 'tr-2', startedAtMs: t0 - 82000, agent: 'Codex', canonicalId: 'codex',
            model: 'gpt-5.3-codex', provider: 'OpenRouter', routeName: 'coding-fallback', status: 200,
            totalMs: 5340, ttftMs: 520, generationMs: 4210, tps: 74.1,
            inputTokens: 42000, outputTokens: 510, cacheReadTokens: 32400, cacheWriteTokens: 0,
            reasoningTokens: 180, contextWindow: 256000, billedCostUsd: 0.0145, cacheSavedUsd: 0.021,
            translated: false, stopReason: 'end_turn', errorSummary: null,
            chain: 'codex → openai(429) → openrouter/gpt-5.3-codex(200)', toolCalls: ['run_command'], hopsCount: 2,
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
              { enabled: true, provider: 'anthropic', model: 'anthropic/claude-sonnet-4-6' },
              { enabled: true, provider: 'openai', model: 'openai/gpt-5.3-codex' },
            ],
            breakerState: 'closed',
          }],
        },
    });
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
    document.querySelector('[data-t="nav:live"]').click();
    await snap('live', async () => {
      await waitFor(async () => { await rich(); return document.querySelector('[data-t="trace:tr-2"]'); });
      document.querySelector('[data-t="trace:tr-2"]')?.click();
      await sleep(320);
      await rich();
    });
    await snap('live-heavy', async () => {
      await sleep(220);
      await waitFor(async () => { await heavy(); return document.querySelector('[data-t="live-inflight-expand"]') && document.querySelector('[data-t="live-next"]'); });
      await heavy();
      await raf2();
    });
    document.querySelector('[data-t="nav:use"]').click();
    await snap('usage', async () => {
      await sleep(320);
      await waitFor(async () => { await rich(); return document.body.innerText.includes('1.56M'); });
      await rich();
      await raf2();
    });
    await snap('usage-heavy', async () => {
      await waitFor(async () => { await heavy(); return document.querySelector('[data-t="usage-group:model"]'); });
      document.querySelector('[data-t="usage-group:model"]')?.click();
      await waitFor(async () => { await heavy(); return document.querySelector('[data-t="usage-expand-rows"]'); });
      await sleep(260);
      await heavy();
    });
    document.querySelector('[data-t="nav:prov"]').click();
    await snap('routes', async () => {
      await waitFor(async () => { await rich(); return document.querySelector('[data-t="prov-sec:routes"]'); });
      document.querySelector('[data-t="prov-sec:routes"]')?.click();
      await sleep(340);
      await rich();
    });
    document.querySelector('[data-t="nav:set"]').click();
    await snap('settings', async () => {
      await waitFor(async () => { await rich(); return document.querySelector('[data-t="set-sec:plugins"]'); });
      await sleep(240);
      await rich();
    });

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
    proc.communicate(timeout=15)
    return proc.returncode == 0 and out_path.is_file()


def run_tray(ui_bin: str, out_dir: pathlib.Path) -> dict:
    # 1. Real unmocked gateway tray run for authoritative C2 memory measurement.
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

    # 2. Deterministic real AppKit Light/Dark + Break-UI Heavy + Idle Dark captures.
    variants = {
        'light': ('tray-light.png', 'light', 'normal'),
        'dark': ('tray-dark.png', 'dark', 'normal'),
        'heavy_light': ('tray-heavy-light.png', 'light', 'heavy'),
        'heavy_dark': ('tray-heavy-dark.png', 'dark', 'heavy'),
        'idle_light': ('tray-idle-light.png', 'light', ''),
        'idle_dark': ('tray-idle-dark.png', 'dark', ''),
    }
    captured = {}
    for key, (fname, theme, mode) in variants.items():
        p = out_dir / fname
        captured[key] = fname if capture_tray_variant(ui_bin, p, theme, mode) else None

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


def run_gui_theme(ui_bin: str, out_dir: pathlib.Path, script_path: pathlib.Path, theme: str) -> dict:
    env = os.environ.copy()
    env['ZENPIE_THEME'] = theme
    env['ZENPIE_NO_FOCUS'] = '1'
    env['ZENPIE_VERIFY_DIR'] = str(out_dir)
    env['ZENPIE_VERIFY_SCRIPT'] = str(script_path)
    env['ZENPIE_EXIT_AFTER_MS'] = '40000'
    proc = subprocess.Popen(
        [str(HERE / 'in-box.sh'), ui_bin, '--gui'],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    host_mb = 0.0
    deadline = time.time() + 45
    while proc.poll() is None and time.time() < deadline:
        cur = phys_mb(proc.pid)
        if cur > host_mb:
            host_mb = cur
        time.sleep(0.25)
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
    ui_bin = sys.argv[1]
    out_dir = pathlib.Path(sys.argv[2])
    out_dir.mkdir(parents=True, exist_ok=True)
    # Wipe stale artifacts so failed/skipped captures never masquerade as fresh passes.
    for old in list(out_dir.glob('*.png')) + list(out_dir.glob('report-*.json')) + [out_dir / 'metrics.json']:
        if old.is_file():
            old.unlink()
    script_path = pathlib.Path(os.environ['LAB']) / 'tmp' / 'gallery_driver.js'
    icons = {5: 'cursor', 6: 'githubcopilot', 7: 'qwen-color'}
    given = {i: (ICONS / f'{name}.svg').read_text() for i, name in icons.items()}
    script_path.write_text(f'const ICONS = {json.dumps(given)};\n{GALLERY_JS}', encoding='utf-8')

    settings_path = pathlib.Path(os.environ['LAB']) / 'home/.claude/settings.json'
    before_settings = settings_path.read_text(encoding='utf-8') if settings_path.is_file() else ''

    light_res = run_gui_theme(ui_bin, out_dir, script_path, 'light')
    tray_res = run_tray(ui_bin, out_dir)
    dark_res = run_gui_theme(ui_bin, out_dir, script_path, 'dark')

    # Wait briefly for C2 WebKit XPC helpers to exit completely
    time.sleep(2.2)
    wk = subprocess.run(['pgrep', '-f', 'com.apple.WebKit.*zenpie'], capture_output=True, text=True)
    residual_webkit = len([l for l in wk.stdout.splitlines() if l.strip()])

    serve_pid_raw = os.environ.get('ZENPIE_SERVE_PID', '').strip()
    serve_mb = round(phys_mb(int(serve_pid_raw)), 2) if serve_pid_raw.isdigit() else 0.0
    idle_total_mb = round(tray_res['idle_mb'] + serve_mb, 2)

    after_settings = settings_path.read_text(encoding='utf-8') if settings_path.is_file() else ''
    settings_changed = before_settings != after_settings

    gates_failed = []
    if tray_res['exit'] != 0:
        gates_failed.append(f"tray exit={tray_res['exit']}")
    for key in ('native', 'light', 'dark', 'heavy_light', 'heavy_dark', 'idle_light', 'idle_dark'):
        fname = tray_res.get(key)
        if not fname or not (out_dir / fname).is_file() or (out_dir / fname).stat().st_size == 0:
            gates_failed.append(f'missing tray shot: {key}')
    for shot_id, _ in SHOTS:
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
        print('GALLERY GATES FAILED:', '; '.join(gates_failed), file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
