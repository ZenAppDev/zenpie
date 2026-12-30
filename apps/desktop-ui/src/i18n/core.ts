import { createContext, useContext } from 'react';
import enComponents from '@locales/en-US/desktop-components.json';
import enPages from '@locales/en-US/desktop-pages.json';
import zhComponents from '@locales/zh-CN/desktop-components.json';
import zhPages from '@locales/zh-CN/desktop-pages.json';

export type Locale = 'zh-CN' | 'en-US';
export type LocalePreference = 'system' | Locale;

export type ZhMessages = typeof zhPages & typeof zhComponents;
export type MessageKey = keyof ZhMessages;

export type ExtractParams<S extends string> =
  string extends S
    ? never
    : S extends `${string}{${infer P}}${infer Rest}`
      ? P | ExtractParams<Rest>
      : never;

type IsWidenedString<S extends string> = string extends S ? true : false;

export type MessageParams<K extends MessageKey> =
  IsWidenedString<ZhMessages[K]> extends true
    ? Record<string, string | number> | undefined
    : [ExtractParams<ZhMessages[K]>] extends [never]
      ? undefined
      : Record<ExtractParams<ZhMessages[K]>, string | number>;

export type PlainMessageKey = {
  [K in MessageKey]: [ExtractParams<ZhMessages[K]>] extends [never] ? K : never;
}[MessageKey];

export type TranslateArgs<K extends MessageKey> =
  MessageParams<K> extends undefined
    ? []
    : undefined extends MessageParams<K>
      ? [params?: Record<string, string | number>]
      : [params: MessageParams<K>];

export type TranslateFn = <K extends MessageKey>(key: K, ...args: TranslateArgs<K>) => string;

export type FormatFn = <K extends MessageKey>(
  key: K,
  params: MessageParams<K> extends undefined ? Record<string, never> : NonNullable<MessageParams<K>>,
) => string;

export type PluralFn = (
  count: number,
  forms: { one: MessageKey; other: MessageKey },
  params?: Record<string, string | number>,
) => string;

export interface I18nContextValue {
  locale: Locale;
  t: TranslateFn;
  tf: FormatFn;
  plural: PluralFn;
}

export const MESSAGES: Record<Locale, Record<MessageKey, string>> = {
  'zh-CN': { ...zhPages, ...zhComponents },
  'en-US': { ...enPages, ...enComponents } as Record<MessageKey, string>,
};

const PLURAL_RULES: Record<Locale, Intl.PluralRules> = {
  'zh-CN': new Intl.PluralRules('zh-CN'),
  'en-US': new Intl.PluralRules('en-US'),
};

export function interpolate(template: string, params?: Record<string, string | number>): string {
  if (!params) return template;
  return template.replace(/\{([A-Za-z0-9_]+)\}/g, (match, name: string) => {
    if (Object.prototype.hasOwnProperty.call(params, name)) {
      return String(params[name]);
    }
    return match;
  });
}

export function selectPlural(locale: Locale, count: number): Intl.LDMLPluralRule {
  return PLURAL_RULES[locale].select(count);
}

export function translate<K extends MessageKey>(
  locale: Locale,
  key: K,
  ...args: TranslateArgs<K>
): string {
  const dict = MESSAGES[locale] ?? MESSAGES['en-US'];
  const template = dict[key] ?? MESSAGES['zh-CN'][key] ?? String(key);
  const params = args[0] as Record<string, string | number> | undefined;
  return interpolate(template, params);
}

const defaultValue: I18nContextValue = {
  locale: 'zh-CN',
  t: ((key: MessageKey, ...args: unknown[]) =>
    translate('zh-CN', key, ...(args as TranslateArgs<typeof key>))) as TranslateFn,
  tf: ((key: MessageKey, params: Record<string, string | number>) =>
    interpolate(MESSAGES['zh-CN'][key] ?? String(key), params)) as FormatFn,
  plural: (count, forms, params) => {
    const key = selectPlural('zh-CN', count) === 'one' ? forms.one : forms.other;
    return interpolate(MESSAGES['zh-CN'][key] ?? String(key), { count, ...params });
  },
};

export const I18nContext = createContext<I18nContextValue>(defaultValue);

export function useI18n(): I18nContextValue {
  return useContext(I18nContext);
}
