#!/usr/bin/env python3
"""Validate locale JSON files under locales/{zh-CN,en-US} for structural, key, and placeholder parity."""
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
LOCALES_DIR = ROOT / 'locales'
BASE_LOCALE = 'zh-CN'
OTHER_LOCALES = ['en-US']
DESKTOP_FILES = ('desktop-pages.json', 'desktop-components.json')
PLACEHOLDER_RE = re.compile(r'\{([A-Za-z0-9_]+)\}')


def load_flat_json(path: pathlib.Path, errors: list[str]) -> dict[str, str]:
    rel = path.relative_to(ROOT)

    def no_dups(pairs: list[tuple[str, object]]) -> dict[str, object]:
        out: dict[str, object] = {}
        for k, v in pairs:
            if k in out:
                errors.append(f'{rel}: duplicate key "{k}"')
            out[k] = v
        return out

    try:
        raw = json.loads(path.read_text(encoding='utf-8'), object_pairs_hook=no_dups)
    except Exception as exc:
        errors.append(f'{rel}: invalid JSON ({exc})')
        return {}

    if not isinstance(raw, dict):
        errors.append(f'{rel}: root must be a JSON object')
        return {}

    clean: dict[str, str] = {}
    for k, v in raw.items():
        if not isinstance(k, str) or not k.strip():
            errors.append(f'{rel}: key must be a non-empty string')
            continue
        if not isinstance(v, str):
            errors.append(f'{rel}: value for "{k}" must be a string')
            continue
        if not v.strip():
            errors.append(f'{rel}: value for "{k}" must not be empty')
        clean[k] = v
    return clean


def extract_placeholders(value: str, rel: pathlib.Path, key: str, errors: list[str]) -> set[str]:
    stripped = value.replace('{{', '').replace('}}', '')
    names: set[str] = set()
    idx = 0
    while idx < len(stripped):
        ch = stripped[idx]
        if ch == '{':
            end = stripped.find('}', idx + 1)
            if end == -1:
                errors.append(f'{rel}: "{key}" has unclosed "{{"')
                break
            inner = stripped[idx + 1 : end]
            if not re.fullmatch(r'[A-Za-z0-9_]+', inner):
                errors.append(f'{rel}: "{key}" has invalid placeholder "{{{inner}}}"')
            else:
                names.add(inner)
            idx = end + 1
        elif ch == '}':
            errors.append(f'{rel}: "{key}" has unmatched "}}"')
            idx += 1
        else:
            idx += 1
    return names


def main() -> int:
    errors: list[str] = []
    base_dir = LOCALES_DIR / BASE_LOCALE
    if not base_dir.is_dir():
        print(f'missing base locale directory: {base_dir.relative_to(ROOT)}')
        return 1

    base_files = sorted(p.name for p in base_dir.glob('*.json'))
    if not base_files:
        print(f'no JSON files found in {base_dir.relative_to(ROOT)}')
        return 1

    loaded: dict[str, dict[str, dict[str, str]]] = {BASE_LOCALE: {}}
    for fname in base_files:
        loaded[BASE_LOCALE][fname] = load_flat_json(base_dir / fname, errors)

    for loc in OTHER_LOCALES:
        loc_dir = LOCALES_DIR / loc
        if not loc_dir.is_dir():
            errors.append(f'missing locale directory: {loc_dir.relative_to(ROOT)}')
            continue
        loc_files = sorted(p.name for p in loc_dir.glob('*.json'))
        if loc_files != base_files:
            missing = sorted(set(base_files) - set(loc_files))
            extra = sorted(set(loc_files) - set(base_files))
            if missing:
                errors.append(f'locales/{loc}: missing files {missing}')
            if extra:
                errors.append(f'locales/{loc}: extra files {extra}')
        loaded[loc] = {}
        for fname in base_files:
            p = loc_dir / fname
            if p.is_file():
                loaded[loc][fname] = load_flat_json(p, errors)

    for loc in OTHER_LOCALES:
        if loc not in loaded:
            continue
        for fname in base_files:
            base_map = loaded[BASE_LOCALE].get(fname, {})
            other_map = loaded[loc].get(fname)
            if other_map is None:
                continue
            base_keys = set(base_map)
            other_keys = set(other_map)
            for k in sorted(base_keys - other_keys):
                errors.append(f'locales/{loc}/{fname}: missing key "{k}"')
            for k in sorted(other_keys - base_keys):
                errors.append(f'locales/{loc}/{fname}: extra key "{k}"')
            for k in sorted(base_keys & other_keys):
                bp = extract_placeholders(base_map[k], (base_dir / fname).relative_to(ROOT), k, errors)
                op = extract_placeholders(other_map[k], (LOCALES_DIR / loc / fname).relative_to(ROOT), k, errors)
                if bp != op:
                    errors.append(
                        f'{fname}: placeholder mismatch for "{k}": {BASE_LOCALE}={sorted(bp)} vs {loc}={sorted(op)}'
                    )

    # Ensure desktop-pages.json and desktop-components.json have no colliding keys.
    if all(f in loaded[BASE_LOCALE] for f in DESKTOP_FILES):
        pages_keys = set(loaded[BASE_LOCALE][DESKTOP_FILES[0]])
        comp_keys = set(loaded[BASE_LOCALE][DESKTOP_FILES[1]])
        overlap = sorted(pages_keys & comp_keys)
        for k in overlap:
            errors.append(
                f'key collision between {DESKTOP_FILES[0]} and {DESKTOP_FILES[1]}: "{k}"'
            )

    if errors:
        print('\n'.join(errors))
        return 1

    print('i18n ok')
    return 0


if __name__ == '__main__':
    sys.exit(main())
