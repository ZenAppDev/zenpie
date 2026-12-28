import type { ReactNode } from 'react';
import { FileTextIcon, PlugIcon, SparklesIcon } from 'lucide-react';
import type { ExtKind, UiExtension, UiKit, UiSnapshot } from '../types';

export const KINDS: [ExtKind, string, ReactNode][] = [
  ['rules', '规则', <FileTextIcon key="rules" />],
  ['skill', '技能', <SparklesIcon key="skill" />],
  ['mcp', 'MCP', <PlugIcon key="mcp" />],
];

export function kindOf(kind: ExtKind) {
  const [, label, icon] = KINDS.find(([k]) => k === kind)!;
  return { label, icon };
}

/** Runs a call and shows the state it returns. */
export type Apply = (next: Promise<UiSnapshot>) => void;

export function membersOf(kit: UiKit, all: UiExtension[]): UiExtension[] {
  return all.filter((e) => kit.items.includes(e.key));
}

export function toggled(list: string[], item: string): string[] {
  return list.includes(item) ? list.filter((x) => x !== item) : [...list, item];
}
