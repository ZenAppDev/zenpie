import type { ReactNode } from 'react';
import { FileTextIcon, PlugIcon, SparklesIcon } from 'lucide-react';
import { translate, useI18n, type Locale, type PlainMessageKey } from '../i18n';
import type { ExtKind, UiExtension, UiKit, UiSnapshot } from '../types';

const KIND_SPECS: readonly [ExtKind, PlainMessageKey, PlainMessageKey, ReactNode][] = [
  ['rules', 'comp.kind.rules', 'comp.kindGroup.rules', <FileTextIcon key="rules" />],
  ['skill', 'comp.kind.skill', 'comp.kindGroup.skill', <SparklesIcon key="skill" />],
  ['mcp', 'comp.kind.mcp', 'comp.kindGroup.mcp', <PlugIcon key="mcp" />],
];

export function getKinds(locale: Locale): [ExtKind, string, ReactNode][] {
  return KIND_SPECS.map(([kind, , groupKey, icon]) => [kind, translate(locale, groupKey), icon]);
}

export function useKinds(): [ExtKind, string, ReactNode][] {
  const { locale } = useI18n();
  return getKinds(locale);
}

/** Backward-compatible default kind list; prefer `useKinds()` or `getKinds(locale)` in localized UI. */
export const KINDS: [ExtKind, string, ReactNode][] = getKinds('zh-CN');

export function kindOf(kind: ExtKind, locale: Locale = 'zh-CN') {
  const [, labelKey, , icon] = KIND_SPECS.find(([k]) => k === kind)!;
  return { label: translate(locale, labelKey), icon };
}

/** Runs a call and shows the state it returns. */
export type Apply = (next: Promise<UiSnapshot>) => void;

export function membersOf(kit: UiKit, all: UiExtension[]): UiExtension[] {
  return all.filter((e) => kit.items.includes(e.key));
}

export function toggled(list: string[], item: string): string[] {
  return list.includes(item) ? list.filter((x) => x !== item) : [...list, item];
}
