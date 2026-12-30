import { useCallback, useEffect, useMemo, type ReactNode } from 'react';
import {
  I18nContext,
  MESSAGES,
  interpolate,
  selectPlural,
  translate,
  type FormatFn,
  type I18nContextValue,
  type Locale,
  type PluralFn,
  type TranslateFn,
} from './core';

export function I18nProvider({
  locale,
  children,
}: {
  locale: Locale;
  children: ReactNode;
}) {
  useEffect(() => {
    if (typeof document !== 'undefined') {
      document.documentElement.lang = locale;
    }
  }, [locale]);

  const t = useCallback<TranslateFn>(
    (key, ...args) => translate(locale, key, ...args),
    [locale],
  );

  const tf = useCallback<FormatFn>(
    (key, params) => {
      const dict = MESSAGES[locale] ?? MESSAGES['en-US'];
      const template = dict[key] ?? MESSAGES['zh-CN'][key] ?? String(key);
      return interpolate(template, params as Record<string, string | number>);
    },
    [locale],
  );

  const plural = useCallback<PluralFn>(
    (count, forms, params) => {
      const key = selectPlural(locale, count) === 'one' ? forms.one : forms.other;
      const dict = MESSAGES[locale] ?? MESSAGES['en-US'];
      const template = dict[key] ?? MESSAGES['zh-CN'][key] ?? String(key);
      return interpolate(template, { count, ...params });
    },
    [locale],
  );

  const value = useMemo<I18nContextValue>(
    () => ({ locale, t, tf, plural }),
    [locale, t, tf, plural],
  );

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}
