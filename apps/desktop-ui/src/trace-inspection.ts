import type { UiTraceInspection, UiTraceRow } from './types.ts';

type Piece = UiTraceInspection['sections'][number]['pieces'][number];
export type InspectionItem = {
  name: string;
  tag: string;
  count: number;
  tokens: number | null;
  pieces: Piece[];
};

export type InspectionGroup = {
  kind: string;
  tokens: number | null;
  items: InspectionItem[];
};

// The prompt breakdown and the volatile preview have independent retention.
// A tool can appear under more than one server, so match all three keys.
export function inspectionGroups(data: UiTraceInspection): InspectionGroup[] {
  const groups: InspectionGroup[] = (data.context?.parts ?? []).map((part) => ({
    kind: part.kind,
    tokens: part.tokens,
    items: part.items.map((item) => ({
      name: item.name, tag: item.tag, count: item.n, tokens: item.tokens, pieces: [],
    })),
  }));
  for (const section of data.sections) {
    let group = groups.find((g) => g.kind === section.kind);
    if (!group) {
      group = { kind: section.kind, tokens: null, items: [] };
      groups.push(group);
    }
    let item = group.items.find((i) => i.name === section.item_name && i.tag === section.tag);
    if (!item) {
      item = { name: section.item_name, tag: section.tag, count: 0, tokens: null, pieces: [] };
      group.items.push(item);
    }
    item.pieces.push(...section.pieces);
  }
  for (const group of groups) {
    if (group.kind === 'chat') group.items.sort((a, b) => (Number(b.name) || 0) - (Number(a.name) || 0));
  }
  const order = ['answer', 'arguments', 'chat', 'results', 'tools', 'files', 'skills', 'memory', 'system', 'upstream'];
  const rank = (kind: string) => order.includes(kind) ? order.indexOf(kind) : order.length;
  return groups.filter((g) => g.tokens || g.items.length).sort((a, b) => rank(a.kind) - rank(b.kind));
}

// A size estimate for payloads without a provider count. Never add to billed usage.
export function estimatedTokens(pieces: Piece[]): number | null {
  const text = pieces.filter((piece) => piece.role !== 'image');
  if (!text.length) return null;
  return text.reduce((n, piece) => n + Math.ceil((piece.size || new TextEncoder().encode(piece.text).length) / 4), 0);
}

// Only explicitly requested inline raster images can be rendered by the webview.
export function browserImageSource(data: UiTraceInspection, imageId: string): string | null {
  const piece = data.sections.find((s) => s.kind === 'browser_image')
    ?.pieces.find((p) => p.role === 'image' && p.name === imageId);
  return piece && /^data:image\/(?:png|jpeg);base64,[a-zA-Z0-9+/]+={0,2}$/.test(piece.text) ? piece.text : null;
}

export function browserCall(trace: Pick<UiTraceRow, 'kind' | 'hops'>) {
  return trace.kind === 'mcp' ? trace.hops.find((h) => h.browserCall)?.browserCall : undefined;
}

export function traceTarget(trace: Pick<UiTraceRow, 'kind' | 'model' | 'hops'>): string {
  if (trace.kind !== 'mcp') return trace.model;
  const call = browserCall(trace);
  if (call) return 'browser.' + call.action;
  // The desktop may use the winning hop's qualified tool ID as the served model.
  const name = trace.model.replace(/^tool:[^:]+::/, '');
  if (name !== 'browser') return name;
  const action = trace.hops.find((h) => h.provider === 'tools-browser' && h.detail?.startsWith('browser.'));
  return action?.detail ?? name;
}
