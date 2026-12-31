#!/usr/bin/env python3
"""Refuse wordings that docs/guides/界面规范.md rules out, in every text the window can show."""
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
PLACES = [
    ('apps/desktop-ui/src', ('.ts', '.tsx')),
    ('crates/gui/zenpie-gui/src', ('.rs',)),
    ('crates/gui/zenpie-gui-model/src', ('.rs',)),
]
ZH_LOCALES_DIR = ROOT / 'locales' / 'zh-CN'
INSTEAD = {
    '连不上': '无法连接', '取不到': '无法获取', '读不了': '无法读取', '读不出': '无法读取', '打不开': '无法打开',
    '看不了': '无法读取', '看不懂': '无法识别', '下载不了': '下载失败', '存不了': '无法保存', '管不住': '不受 ZenPie 限制',
    '没人在用': '未启用', '谁在用': '启用范围', '给谁用': '启用范围', '关掉': '停用', '没有打开': '未启用',
    '还没有': '尚未、暂无，或「请……」', '出错了': '请求失败', '不对"': '无效', '它': '写出名称，或省略',
    '这台电脑': '本机', '信得过': '来源可信', '用到再': '按需', '一开始就': '始终', '自己填': '自定义',
    '公仔': '界面文案不暴露内部设计隐喻', 'P50 首字': '首字延迟（P50）', '首字 TTFT': '首字延迟', '速度与首字': '生成速度',
    '二进制': '具体服务或程序名（如「网关服务」「桌面应用」）',
}
TEXT = re.compile(r'"[^"\n]*"|\'[^\'\n]*\'|`[^`]*`|>[^<>{}\n]+<|^\s*[^\s/*#{}<>()=;]*[\u4e00-\u9fff][^{}<>=;]*$', re.M)
COMMENT = re.compile(r'^\s*(//|/\*|\*|#|\{/\*)')

bad = []
for place, ends in PLACES:
    for path in sorted((ROOT / place).rglob('*')):
        if path.suffix not in ends or path.name.endswith('.d.ts') or 'panelui' in path.parts:
            continue
        source = path.read_text(encoding='utf-8').split('#[cfg(test)]')[0]
        for number, line in enumerate(source.splitlines(), 1):
            if COMMENT.match(line):
                continue
            for text in TEXT.findall(line):
                bad += [f'{path.relative_to(ROOT)}:{number}: “{word}” → {better}' for word, better in INSTEAD.items() if word in text]
if ZH_LOCALES_DIR.is_dir():
    for path in sorted(ZH_LOCALES_DIR.glob('*.json')):
        data = json.loads(path.read_text(encoding='utf-8'))
        if isinstance(data, dict):
            for key, value in data.items():
                if not isinstance(value, str):
                    continue
                quoted = f'"{value}"'
                bad += [
                    f'{path.relative_to(ROOT)}[{key}]: “{word}” → {better}'
                    for word, better in INSTEAD.items()
                    if word in quoted
                ]
if bad:
    print('\n'.join(bad))
    sys.exit(1)
print('wording ok')
