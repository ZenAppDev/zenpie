"""Live, Usage, Fallback Routing (in Vendors), and Settings E2E scene against the isolated sandbox gateway."""
import json
import pathlib
import shutil
import sys
import time

from drive import HOME, Window, ask_claude, gateway, read, until

NETWORK_TOML = HOME / '.zenpie/config/network.toml'
DESKTOP_JSON = HOME / '.zenpie/config/desktop.json'


def desktop_prefs():
    try:
        return json.loads(read(DESKTOP_JSON))
    except ValueError:
        return {}


def saved_routes():
    return [r.get('name') for r in gateway().get('router', {}).get('routes', [])]


def rich_telemetry():
    """Synthetic telemetry aligned with Z4 contract: inputTokens is total prompt tokens (incl. cache)."""
    t0 = int(time.time() * 1000)
    extra_traces = [
        {
            'requestId': f'tr-extra-{i}', 'startedAtMs': t0 - (i + 4) * 38000,
            'agent': 'Claude Code' if i % 2 == 0 else 'Codex',
            'canonicalId': 'claude' if i % 2 == 0 else 'codex',
            'model': 'claude-sonnet-4-6' if i % 2 == 0 else 'gpt-5.3-codex',
            'provider': 'Anthropic' if i % 2 == 0 else 'OpenAI',
            'routeName': 'coding-fallback' if i % 3 == 0 else None,
            'status': 200, 'totalMs': 2400 + i * 190, 'ttftMs': 310 + i * 15,
            'generationMs': 2050 + i * 170, 'tps': round(86.0 - i * 0.9, 1),
            'inputTokens': (8200 + i * 600) + (26000 + i * 1200), 'outputTokens': 410 + i * 25,
            'cacheReadTokens': 26000 + i * 1200, 'cacheWriteTokens': 0, 'reasoningTokens': 0,
            'contextWindow': 200000, 'billedCostUsd': round(0.011 + i * 0.001, 4),
            'cacheSavedUsd': 0.019, 'translated': False, 'stopReason': 'end_turn',
            'errorSummary': None, 'chain': 'agent → provider', 'toolCalls': [], 'hopsCount': 1,
            'hops': [{'provider': 'Anthropic' if i % 2 == 0 else 'OpenAI', 'model': 'claude-sonnet-4-6', 'status': 200, 'latencyMs': 2400, 'outcome': 'ok', 'detail': None}],
        }
        for i in range(16)
    ]
    return {
        'flow': {'tokPerSec': 84.2, 'p50TtftMs': 360, 'requestsLastMin': 9},
        'traces': [
            {
                'requestId': 'tr-1', 'startedAtMs': t0 - 22000, 'agent': 'Claude Code', 'canonicalId': 'claude',
                'model': 'claude-sonnet-4-6', 'provider': 'Anthropic', 'routeName': 'coding-fallback', 'status': 200,
                'totalMs': 4120, 'ttftMs': 340, 'generationMs': 3780, 'tps': 88.6,
                'inputTokens': 66400, 'outputTokens': 640, 'cacheReadTokens': 49800, 'cacheWriteTokens': 2400,
                'reasoningTokens': 210, 'contextWindow': 200000, 'billedCostUsd': 0.0182, 'cacheSavedUsd': 0.0448,
                'translated': False, 'stopReason': 'tool_use', 'errorSummary': None,
                'chain': 'claude → anthropic/claude-sonnet-4-6', 'toolCalls': [{'name': 'read_file', 'count': 2}, {'name': 'edit_file', 'count': 1}], 'hopsCount': 1,
                'hops': [{'provider': 'Anthropic', 'model': 'claude-sonnet-4-6', 'status': 200, 'latencyMs': 4120, 'outcome': 'ok', 'detail': None}],
            },
            {
                'requestId': 'tr-2', 'startedAtMs': t0 - 78000, 'agent': 'Codex', 'canonicalId': 'codex',
                'model': 'gpt-5.3-codex', 'provider': 'OpenRouter', 'routeName': 'coding-fallback', 'status': 200,
                'totalMs': 5340, 'ttftMs': 520, 'generationMs': 4210, 'tps': 74.1,
                'inputTokens': 42000, 'outputTokens': 510, 'cacheReadTokens': 32400, 'cacheWriteTokens': 0,
                'reasoningTokens': 180, 'contextWindow': 256000, 'billedCostUsd': 0.0145, 'cacheSavedUsd': 0.021,
                'translated': False, 'stopReason': 'end_turn', 'errorSummary': None,
                'chain': 'codex → openai(429) → openrouter/gpt-5.3-codex(200)', 'toolCalls': [{'name': 'run_command', 'count': 2}], 'hopsCount': 2,
                'hops': [
                    {'provider': 'OpenAI', 'model': 'gpt-5.3-codex', 'status': 429, 'latencyMs': 610, 'outcome': 'failed', 'detail': '限流回退'},
                    {'provider': 'OpenRouter', 'model': 'gpt-5.3-codex', 'status': 200, 'latencyMs': 4730, 'outcome': 'ok', 'detail': '自动接管'},
                ],
            },
            {
                'requestId': 'tr-3', 'startedAtMs': t0 - 150000, 'agent': 'Pi', 'canonicalId': 'pi',
                'model': 'deepseek-v4', 'provider': 'DeepSeek', 'routeName': None, 'status': 429,
                'totalMs': 540, 'ttftMs': None, 'generationMs': None, 'tps': None,
                'inputTokens': 3200, 'outputTokens': 0, 'cacheReadTokens': 0, 'cacheWriteTokens': 0,
                'reasoningTokens': 0, 'contextWindow': 128000, 'billedCostUsd': 0, 'cacheSavedUsd': 0,
                'translated': False, 'stopReason': None, 'errorSummary': '上游返回 429 限流，已进入冷却队列',
                'chain': 'pi → deepseek/deepseek-v4（429）', 'toolCalls': [], 'hopsCount': 1,
                'hops': [{'provider': 'DeepSeek', 'model': 'deepseek-v4', 'status': 429, 'latencyMs': 540, 'outcome': 'failed', 'detail': 'rate_limit_exceeded'}],
            },
            *extra_traces,
        ],
        'usageStatus': {'available': True, 'reason': None, 'pluginId': 'observer-sqlite'},
        'usageSummary': {
            'available': True, 'range': 'today', 'requests': 148, 'errorRequests': 2,
            'inputTokens': 1936000, 'outputTokens': 168400, 'cacheReadTokens': 1524000, 'cacheWriteTokens': 64000,
            'reasoningTokens': 42200, 'totalTokens': 2104400, 'cacheHitRatePct': 78.7, 'avgTtftMs': 410, 'p50TtftMs': 360,
            'outputTps': 84.2, 'billedCostUsd': 3.42, 'cacheSavedUsd': 2.18,
            'timeseries': [
                {'bucketStartMs': t0 - 6 * 3600000, 'requests': 14, 'errorRequests': 0, 'inputTokens': 180000, 'outputTokens': 19000, 'cacheReadTokens': 142000, 'totalTokens': 199000, 'billedCostUsd': 0.31},
                {'bucketStartMs': t0 - 5 * 3600000, 'requests': 22, 'errorRequests': 0, 'inputTokens': 276000, 'outputTokens': 26000, 'cacheReadTokens': 215000, 'totalTokens': 302000, 'billedCostUsd': 0.48},
                {'bucketStartMs': t0 - 4 * 3600000, 'requests': 29, 'errorRequests': 1, 'inputTokens': 400000, 'outputTokens': 35000, 'cacheReadTokens': 318000, 'totalTokens': 435000, 'billedCostUsd': 0.72},
                {'bucketStartMs': t0 - 3 * 3600000, 'requests': 34, 'errorRequests': 0, 'inputTokens': 470000, 'outputTokens': 41400, 'cacheReadTokens': 374000, 'totalTokens': 511400, 'billedCostUsd': 0.84},
                {'bucketStartMs': t0 - 2 * 3600000, 'requests': 21, 'errorRequests': 1, 'inputTokens': 262000, 'outputTokens': 21000, 'cacheReadTokens': 204000, 'totalTokens': 283000, 'billedCostUsd': 0.46},
                {'bucketStartMs': t0 - 1 * 3600000, 'requests': 28, 'errorRequests': 0, 'inputTokens': 348000, 'outputTokens': 26000, 'cacheReadTokens': 271000, 'totalTokens': 374000, 'billedCostUsd': 0.61},
            ],
            'byAgent': [
                {'key': 'claude', 'label': 'Claude Code', 'requests': 94, 'failedRequests': 1, 'inputTokens': 1352000, 'outputTokens': 112400, 'cacheReadTokens': 1084000, 'totalTokens': 1464400, 'billedCostUsd': 2.28, 'avgTtftMs': 360, 'avgTps': 88.4, 'cacheHitRatePct': 80.2},
                {'key': 'codex', 'label': 'Codex', 'requests': 38, 'failedRequests': 1, 'inputTokens': 444000, 'outputTokens': 41000, 'cacheReadTokens': 342000, 'totalTokens': 485000, 'billedCostUsd': 0.86, 'avgTtftMs': 440, 'avgTps': 76.2, 'cacheHitRatePct': 77.0},
                {'key': 'pi', 'label': 'Pi', 'requests': 16, 'failedRequests': 0, 'inputTokens': 140000, 'outputTokens': 15000, 'cacheReadTokens': 98000, 'totalTokens': 155000, 'billedCostUsd': 0.28, 'avgTtftMs': 390, 'avgTps': 91.5, 'cacheHitRatePct': 70.0},
            ],
            'byModel': [
                {'key': 'anthropic/claude-sonnet-4-6', 'label': 'Claude Sonnet 4.6', 'requests': 94, 'failedRequests': 1, 'inputTokens': 1352000, 'outputTokens': 112400, 'cacheReadTokens': 1084000, 'totalTokens': 1464400, 'billedCostUsd': 2.28, 'avgTtftMs': 360, 'avgTps': 88.4, 'cacheHitRatePct': 80.2},
                {'key': 'openai/gpt-5.3-codex', 'label': 'GPT-5.3 Codex', 'requests': 38, 'failedRequests': 1, 'inputTokens': 444000, 'outputTokens': 41000, 'cacheReadTokens': 342000, 'totalTokens': 485000, 'billedCostUsd': 0.86, 'avgTtftMs': 440, 'avgTps': 76.2, 'cacheHitRatePct': 77.0},
            ],
            'byProvider': [
                {'key': 'anthropic', 'label': 'Anthropic', 'requests': 94, 'failedRequests': 1, 'inputTokens': 1352000, 'outputTokens': 112400, 'cacheReadTokens': 1084000, 'totalTokens': 1464400, 'billedCostUsd': 2.28, 'avgTtftMs': 360, 'avgTps': 88.4, 'cacheHitRatePct': 80.2},
                {'key': 'openai', 'label': 'OpenAI', 'requests': 38, 'failedRequests': 1, 'inputTokens': 444000, 'outputTokens': 41000, 'cacheReadTokens': 342000, 'totalTokens': 485000, 'billedCostUsd': 0.86, 'avgTtftMs': 440, 'avgTps': 76.2, 'cacheHitRatePct': 77.0},
            ],
        },
    }


with Window(lambda: '') as w:
    # Prepare Claude Code off camera so Live has a real active agent ready.
    until(lambda: w.there('@pw:agent-claude'), 15)
    if not w.is_on('@pw:agent-claude'):
        w.go('@pw:agent-claude', .3)
        if until(lambda: w.there('@turn-on'), 5):
            w.go('@turn-on', .2)
            until(lambda: not w.there('[data-panel]'), 5)
    until(lambda: w.is_on('@pw:agent-claude'), 10)
    time.sleep(.6)

    w.film()

    w.part('live', '实时页：进行中请求与日志展开', '先跑真实网关请求，再查看生成速度、首字延迟、上下文窗口与回退尝试展开')
    w.go('@nav:live', .5)
    until(lambda: w.there('@live-refresh'), 5)
    reply = ask_claude(tools=True)
    saw_live = until(lambda: w.there('@live-inflight'), 6)
    w.check('live page shows the in-flight request while running', saw_live is not None, f'{saw_live} ms')
    if saw_live is not None:
        w.check('the live row starts in the connecting phase', w.there('~连接中') > 0)
        w.go('[data-t^="inflight:"]', .1)
        w.check('thinking begins before any answer text', until(lambda: w.there('~思考中'), 4) is not None)
        w.check('streamed MCP call displays its tool name', until(lambda: w.there('~调用 mcp__lab__lookup'), 3) is not None)
        if (HOME / '.zenpie/data/plugins/observer-usage').is_dir():
            w.check('arguments arrive during the tool pause', until(lambda: w.there('@trace-content >> ~new-record'), 2) is not None)
            w.shot('1-tool-inflight')
        w.check('the live row switches to answering on text', until(lambda: w.there('~回答中'), 5) is not None)
        if (HOME / '.zenpie/data/plugins/observer-usage').is_dir():
            w.check('live answer preview contains upstream text', until(lambda: w.there('~word0'), 3) is not None)
    w.shot('1-live-inflight')
    answer, err = reply.communicate(timeout=20)
    w.check('the real gateway request finishes cleanly', 'message_stop' in answer, err[-200:])
    if saw_live is not None and (HOME / '.zenpie/data/plugins/observer-usage').is_dir():
        w.check('expanded live row follows completion into history', until(lambda: w.there('@live-traces >> ~word39'), 6) is not None)
        w.check('reasoning content is excluded', not w.there('~private-marker'))
        for kind, text in [('arguments', 'new-record'), ('results', 'lab-record-321'), ('tools', 'Find lab records'), ('chat', 'Find the test record')]:
            if w.there('@trace-group:' + kind):
                w.go('@trace-group:' + kind, .15)
            w.check('history shows ' + kind, w.there('@trace-content >> ~' + text) > 0)
            if kind == 'results':
                w.shot('1-tool-result')
        w.shot('1-history-content')
    time.sleep(.5)
    w.overlay(rich_telemetry())
    until(lambda: w.there('@trace:tr-2'), 5)
    w.go('@trace:tr-2', .6)
    w.check('clicking a fallback trace expands hops waterfall and Z4-aligned context breakdown',
            w.there('~限流回退') > 0 and w.there('~42.0K / 256K') > 0 and w.there('~9,600') > 0 and w.there('~run_command ×2') > 0)
    w.check('high trace volume renders search and pagination controls', w.there('@live-search') > 0 and w.there('@live-next') > 0)
    w.shot('2-live-traces')

    w.part('usage', '用量页：24 小时固定时间槽与明细切换', '查看 4 格 KPI、固定 24 小时槽柱状图与明细维度切换')
    w.go('@nav:use', .5)
    until(lambda: w.there('@usage-range:all'), 5)
    time.sleep(.3)
    w.overlay(rich_telemetry())
    w.check('usage page renders populated KPI, 4 range presets, and summary table', until(lambda: w.there('~2.10M'), 5) is not None)
    w.go('@usage-metric:requests', .5)
    w.go('@usage-metric:cost', .5)
    w.go('@usage-metric:tokens', .4)
    w.go('@usage-group:model', .5)
    w.check('switching usage breakdown to model shows model rows', until(lambda: w.there('~Claude Sonnet 4.6'), 5) is not None)
    w.go('@usage-group:provider', .5)
    w.check('switching usage breakdown to provider shows provider rows', until(lambda: w.there('~Anthropic'), 5) is not None)
    w.go('@usage-group:agent', .4)
    w.shot('3-usage')
    w.overlay(None)

    w.part('routing', '供应商 → 模型路由：编排多模型顺序路由', '在供应商页切到模型路由，新建 coding-fallback 路由链')
    w.go('@nav:prov', .5)
    until(lambda: w.there('@prov-sec:routes'), 5)
    w.go('@prov-sec:routes', .5)
    until(lambda: w.there('@route-new'), 5)
    w.go('@route-new', .4)
    until(lambda: w.there('@route-name'), 5)
    w.fill('@route-name', 'coding-fallback')
    w.go('@route-cand-add', .3)
    w.go('@route-save', .5)
    saved = until(lambda: w.there('~coding-fallback') and 'coding-fallback' in saved_routes(), 6)
    w.check('saving a fallback route displays it and persists to gateway.json', saved is not None, f'{saved} ms, {saved_routes()}')
    w.shot('4-routing')

    w.part('sections', '系统设置：插件、网络与深浅主题切换', '巡检纯净的 4 项系统设置，保存直连并实时切换深色主题')
    w.go('@nav:set', .5)
    w.check('plugins tab lists installed plugins', until(lambda: w.there('~Claude Code'), 5) is not None)
    time.sleep(.35)
    w.shot('5-plugins')

    w.go('@set-sec:network', .5)
    until(lambda: w.there('@net-mode:direct'), 5)
    w.go('@net-no-proxy-edit', .3)
    w.type(', 10.0.0.1, ')
    w.go('@net-no-proxy-save', .3)
    chip = until(lambda: w.there('@no-proxy >> =10.0.0.1') and '10.0.0.1' in read(NETWORK_TOML), 6)
    w.check('editing the no-proxy list saves it in place', chip is not None, f'{chip} ms')
    w.go('@net-mode:direct', .3)
    w.go('@net-save', .3)
    w.check('a direct connection has no no-proxy list', until(lambda: w.there('@no-proxy') == 0, 5) is not None)
    net_saved = until(lambda: w.there('~已保存') and 'direct' in read(NETWORK_TOML), 6)
    w.check('saving network settings shows receipt and writes network.toml', net_saved is not None, f'{net_saved} ms')
    w.shot('6-network')

    w.go('@set-sec:sync', .5)
    w.check('sync tab lists local workspace server', until(lambda: w.there('~本机服务'), 5) is not None)

    w.go('@set-sec:general', .5)
    until(lambda: w.there('@set-theme:dark'), 5)
    w.go('@set-theme:dark', .6)
    dark_on = until(lambda: w.there('html.dark') == 1, 5)
    time.sleep(.35)
    w.shot('7-general-dark')
    w.go('@set-theme:light', .5)
    dark_off = until(lambda: w.there('html.dark') == 0, 5)
    w.check('general tab toggles html.dark class cleanly on light/dark switch', dark_on is not None and dark_off is not None, f'dark={dark_on}ms light={dark_off}ms')

    w.go('@set-reduce-motion', .4)
    rm_saved = until(lambda: w.there('html[data-reduce-motion="true"]') == 1 and desktop_prefs().get('reduce_motion') is True, 6)
    w.check('toggling reduce-motion sets html attribute and persists desktop.json', rm_saved is not None, f'{rm_saved} ms, {desktop_prefs()}')

    w.film_stop()

# Verify persisted route, network config, and desktop preferences survive a real window restart.
reload_dir = pathlib.Path(sys.argv[2]) / 'reload'
orig_out = sys.argv[2]
sys.argv[2] = str(reload_dir)
try:
    with Window(lambda: '') as w2:
        until(lambda: w2.there('@nav:prov'), 15)
        w2.check('reduce-motion preference survives window restart', until(lambda: w2.there('html[data-reduce-motion="true"]') == 1, 8) is not None)
        w2.go('@nav:prov', .4)
        until(lambda: w2.there('@prov-sec:routes'), 8)
        w2.go('@prov-sec:routes', .4)
        w2.check('saved fallback route survives window restart', until(lambda: w2.there('~coding-fallback'), 8) is not None)
        w2.go('@nav:set', .4)
        until(lambda: w2.there('@set-sec:network'), 8)
        w2.go('@set-sec:network', .4)
        w2.check('saved direct network mode survives window restart', until(lambda: w2.there('@net-mode:direct') and 'direct' in read(NETWORK_TOML), 8) is not None)
finally:
    sys.argv[2] = orig_out
    shutil.rmtree(reload_dir, ignore_errors=True)
