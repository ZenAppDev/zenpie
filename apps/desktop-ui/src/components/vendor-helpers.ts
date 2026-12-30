import { translate, type Locale } from '../i18n';
import type { UiAuthMethod, UiConfigField, UiPluginSettings } from '../types';

const LOGIN_METHOD_IDS = new Set(['local_import', 'device_code', 'oauth', 'team']);
const SCALAR_SETUP_KINDS = new Set(['text', 'multiline_text', 'integer', 'number', 'select']);

export function loginMethodsOf(methods: UiAuthMethod[], isLocalWorkspace: boolean): UiAuthMethod[] {
  return methods.filter((m) => {
    if (!LOGIN_METHOD_IDS.has(m.id)) return false;
    if (!isLocalWorkspace && m.id === 'local_import') return false;
    return true;
  });
}

export function supportsApiKey(methods: UiAuthMethod[]): boolean {
  return methods.some((m) => m.id === 'api_key');
}

function hasDefault(field: UiConfigField): boolean {
  if (field.default === null || field.default === undefined) return false;
  if (typeof field.default === 'string') return field.default.trim() !== '';
  return true;
}

/**
 * Pure schema-driven onboarding field selection (zero plugin-ID or field-key hardcoding):
 * - Keyless providers surface all non-advanced fields (their settings ARE the setup).
 * - Other providers surface non-advanced fields that are required, `allow_hosts`, or scalar inputs
 *   without a default value (i.e. fields the plugin cannot assume on its own).
 */
export function onboardingFieldsOf(
  settings: UiPluginSettings | null,
  keyless = false,
): UiConfigField[] {
  if (!settings) return [];
  const primary = settings.fields.filter((f) => !f.advanced);
  if (keyless) return primary;
  return primary.filter(
    (f) =>
      f.required ||
      f.kind === 'allow_hosts' ||
      (SCALAR_SETUP_KINDS.has(f.kind) && !hasDefault(f)),
  );
}

export function fieldVisible(field: UiConfigField, values: Record<string, unknown>): boolean {
  if (!field.visibleWhen) return true;
  return values[field.visibleWhen.field] === field.visibleWhen.equals;
}

export function parseHostList(raw: string): string[] {
  const out: string[] = [];
  for (const part of raw.split(/[\s,]+/)) {
    const h = part.trim().toLowerCase();
    if (h && !out.includes(h)) out.push(h);
  }
  return out;
}

export function isHostCovered(host: string, allowed: string[]): boolean {
  const target = host.trim().toLowerCase();
  if (!target) return true;
  return allowed.some((entry) => {
    const rule = entry.trim().toLowerCase();
    if (!rule) return false;
    if (rule === target) return true;
    if (rule.startsWith('*.')) {
      const suffix = rule.slice(1); // includes leading '.'
      return target.endsWith(suffix) && target.length > suffix.length;
    }
    return false;
  });
}

export function defaultSettingsValuesOf(settings: UiPluginSettings): Record<string, unknown> {
  const next: Record<string, unknown> = {};
  for (const f of settings.fields) {
    if (f.kind === 'allow_hosts') continue;
    if (f.key in settings.values) {
      next[f.key] = settings.values[f.key];
    } else if (f.default !== null && f.default !== undefined) {
      next[f.key] = f.default;
    } else if (f.kind === 'bool') {
      next[f.key] = false;
    } else if (f.kind === 'string_list' || f.kind === 'multi_select') {
      next[f.key] = [];
    } else {
      next[f.key] = '';
    }
  }
  return next;
}

/**
 * Extracts a URL host from any text field value, or expands a bare slug when the field's
 * placeholder declares a URL template like `https://<name>.example.com`.
 */
export function extractHostFromField(field: UiConfigField, rawValue: string): string | null {
  if (field.kind !== 'text') return null;
  const trimmed = rawValue.trim();
  if (!trimmed) return null;

  if (trimmed.includes('://')) {
    try {
      const url = new URL(trimmed);
      return url.hostname ? url.hostname.toLowerCase() : null;
    } catch {
      return null;
    }
  }

  const placeholder = field.placeholder?.trim() ?? '';
  const tplMatch = /^https?:\/\/<[^>]+>(\.[a-z0-9.-]+)/i.exec(placeholder);
  if (tplMatch && !/[\s/.:]/.test(trimmed)) {
    return `${trimmed.toLowerCase()}${tplMatch[1]!.toLowerCase()}`;
  }

  const looksLikeUrlField = /https?:\/\//i.test(placeholder);
  if (looksLikeUrlField && trimmed.includes('.') && !/\s/.test(trimmed)) {
    try {
      const url = new URL(`https://${trimmed}`);
      return url.hostname && url.hostname.includes('.') ? url.hostname.toLowerCase() : null;
    } catch {
      return null;
    }
  }
  return null;
}

/** Returns hosts referenced by visible text fields that are not yet allowed by manifest or granted_hosts. */
export function suggestMissingHosts(
  fields: UiConfigField[],
  values: Record<string, unknown>,
  grantedHosts: string[],
  manifestHosts: string[],
): string[] {
  const hasAllowHosts = fields.some((f) => f.kind === 'allow_hosts');
  if (!hasAllowHosts) return [];
  const covered = [...manifestHosts, ...grantedHosts];
  const missing: string[] = [];
  for (const field of fields) {
    if (!fieldVisible(field, values)) continue;
    const host = extractHostFromField(field, String(values[field.key] ?? ''));
    if (host && !isHostCovered(host, covered) && !missing.includes(host)) {
      missing.push(host);
    }
  }
  return missing;
}

/**
 * If the plugin manifest explicitly allows private network access and a text field's placeholder
 * is a loopback HTTP URL (e.g. `http://127.0.0.1:11434`), returns it as a one-click local preset.
 */
export function localPresetOf(
  field: UiConfigField,
  allowPrivateNetwork: boolean,
): { url: string; host: string } | null {
  if (!allowPrivateNetwork || field.kind !== 'text' || !field.placeholder) return null;
  const candidate = field.placeholder.trim();
  if (!/^http:\/\/(127\.0\.0\.1|localhost)(:\d+)?(\/|$)/i.test(candidate)) return null;
  try {
    const url = new URL(candidate);
    return url.hostname ? { url: candidate, host: url.hostname.toLowerCase() } : null;
  } catch {
    return null;
  }
}

export function buildSettingsPayload(
  allFields: UiConfigField[],
  requiredFields: UiConfigField[],
  values: Record<string, unknown>,
  locale: Locale = 'zh-CN',
): { ok: true; payload: Record<string, unknown> } | { ok: false; error: string } {
  for (const f of requiredFields) {
    if (f.kind === 'allow_hosts' || !fieldVisible(f, values)) continue;
    const val = values[f.key];
    if (val === undefined || val === null || String(val).trim() === '') {
      return { ok: false, error: translate(locale, 'drawer.vendor.fieldRequired', { label: f.label }) };
    }
  }
  const payload: Record<string, unknown> = {};
  for (const f of allFields) {
    if (f.kind === 'allow_hosts') continue;
    const val = values[f.key];
    if (f.kind === 'integer' || f.kind === 'number') {
      const s = String(val ?? '').trim();
      if (s !== '') {
        const num = Number(s);
        if (!Number.isNaN(num)) payload[f.key] = num;
      }
    } else if (f.kind === 'string_list') {
      const items = Array.isArray(val)
        ? val.map((x) => String(x).trim()).filter(Boolean)
        : String(val ?? '')
            .split(/[\n,]+/)
            .map((x) => x.trim())
            .filter(Boolean);
      if (items.length > 0) payload[f.key] = items;
    } else if (f.kind === 'bool') {
      payload[f.key] = Boolean(val);
    } else if (f.kind === 'json_object') {
      const raw = typeof val === 'string' ? val.trim() : '';
      if (raw) {
        try {
          payload[f.key] = JSON.parse(raw);
        } catch {
          return { ok: false, error: translate(locale, 'drawer.vendor.fieldInvalidJson', { label: f.label }) };
        }
      }
    } else {
      const s = String(val ?? '').trim();
      if (s !== '') payload[f.key] = s;
    }
  }
  return { ok: true, payload };
}
