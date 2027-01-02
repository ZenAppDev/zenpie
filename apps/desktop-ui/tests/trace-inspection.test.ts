import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { browserCall, browserImageSource, estimatedTokens, inspectionGroups, traceTarget } from '../src/trace-inspection.ts';

describe('trace content', () => {
  it('keeps token counts after preview eviction and matches tool tags within a part', () => {
    const groups = inspectionGroups({
      context: { tokens: 120, counted: true, parts: [
        { kind: 'tools', tokens: 120, items: [
          { name: 'lookup', tag: 'first', n: 2, tokens: 75 },
          { name: 'lookup', tag: 'second', n: 1, tokens: 45 },
        ] },
      ] },
      sections: [{ kind: 'tools', item_name: 'lookup', tag: 'second',
        pieces: [{ name: 'lookup', role: 'tool', text: 'schema', size: 6 }] }],
    });
    assert.equal(groups[0].tokens, 120);
    assert.equal(groups[0].items[0].pieces.length, 0);
    assert.equal(groups[0].items[0].count, 2);
    assert.equal(groups[0].items[1].pieces[0].text, 'schema');
  });

  it('identifies the browser action and excludes image metadata from text usage', () => {
    const image = { role: 'image', text: 'PNG', name: '', size: 0 };
    assert.equal(estimatedTokens([image]), null);
    assert.equal(estimatedTokens([image, { role: 'results', text: 'abcd', name: '', size: 4 }]), 1);
    const trace = { kind: 'mcp', model: 'browser', hops: [
      { provider: 'tools-browser', model: null, status: null, latencyMs: 20, outcome: 'ok', detail: 'browser.snapshot' },
    ] };
    assert.equal(traceTarget(trace), 'browser.snapshot');
    assert.equal(traceTarget({ ...trace, model: 'tool:tools-browser::browser' }), 'browser.snapshot');
    assert.equal(traceTarget({ ...trace, kind: 'inference' }), 'browser');
    assert.equal(traceTarget({ ...trace, hops: [] }), 'browser');
  });

  it('uses Browser metadata even if the hop detail describes a failure', () => {
    const metadata = { action: 'type', argument_tokens_est: 16, result_tokens_est: 4, image_count: 0 };
    const trace = { kind: 'mcp', model: 'tool:tools-browser::browser', hops: [
      { provider: 'tools-browser', model: null, status: 400, latencyMs: 20, outcome: 'error',
        detail: 'unknown ref', browserCall: metadata },
    ] };
    assert.equal(traceTarget(trace), 'browser.type');
    assert.deepEqual(browserCall(trace), metadata);
    assert.equal(browserCall({ ...trace, kind: 'inference' }), undefined);
  });

  it('only accepts the requested inline screenshot and excludes non-raster sources', () => {
    const src = 'data:image/png;base64,iVBORw0KGgo=';
    const piece = { role: 'image', text: src, name: 'one', size: 0 };
    const data = { context: null, sections: [{ kind: 'browser_image', item_name: '', tag: '', pieces: [piece] }] };
    assert.equal(browserImageSource(data, 'one'), src);
    assert.equal(browserImageSource(data, 'two'), null);
    for (const text of ['https://example.org/', 'data:image/svg+xml;base64,AA==', 'data:image/jpeg;base64,<>']) {
      piece.text = text;
      assert.equal(browserImageSource(data, 'one'), null);
    }
  });

  it('shows an MCP result without inventing a billed usage count', () => {
    const [result] = inspectionGroups({ context: null, sections: [
      { kind: 'results', item_name: 'lookup', tag: '',
        pieces: [{ name: 'lookup', role: 'results', text: 'abc…', size: 81 }] },
    ] });
    assert.equal(result.tokens, null);
    assert.equal(result.items[0].tokens, null);
    assert.equal(estimatedTokens(result.items[0].pieces), 21);
  });
});
