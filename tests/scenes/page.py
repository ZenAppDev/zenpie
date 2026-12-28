"""Build the one review page, /tmp/zenpie-lab/out/index.html, from everything the scenes and the gallery left there.

    page.py <out>                         rebuild it
    page.py <out> <scene> <title> <side>  after a scene: note its title and what the file panel shows, then rebuild

An optional <out>/review.json says what this round asks of the operator:
    {"round": "name", "look": ["ext", "first/off", "gallery/ext"],
     "ask": {"question": "", "why": "", "options": [{"key": "a", "name": "", "result": "", "best": true, "image": "a.png"}]}}
A picture is a path inside <out>.
Without it every part is up for review.
"""
import json
import pathlib
import sys

HERE = pathlib.Path(__file__).resolve().parent
ORDER = ['ops', 'first', 'ext', 'link', 'model', 'vendor', 'install', 'offline']


def load(path):
    return json.loads(path.read_text(encoding='utf-8')) if path.is_file() else {}


def scene(out, name):
    d = load(out / name / 'path.json')
    if not d.get('parts') or not (out / name / 'scene.mp4').is_file():
        return None
    ends = [p['t'] for p in d['parts'][1:]] + [d['length']]
    items = [{**p, 'id': f'{name}/{p["id"]}', 'end': end} for p, end in zip(d['parts'], ends)]
    return {'id': name, 'title': d.get('title', name), 'side': d.get('side', ''), 'film': f'{name}/scene.mp4',
            'items': items, 'steps': d['steps'], 'path': d['path'], 'files': d['files']}


def gallery(out):
    m = load(out / 'gallery/metrics.json')
    items = [{'id': f'gallery/{slug}', 'name': title, 'see': '浅色和深色', 'images': [f'gallery/{slug}-{t}.png' for t in ('light', 'dark')]}
             for slug, title in m.get('shots', []) if (out / f'gallery/{slug}-light.png').is_file()]
    tray = m.get('tray', {})
    if tray.get('light') and tray.get('dark'):
        items.append({'id': 'gallery/tray', 'name': '菜单栏面板 · 常规实时与额度', 'see': 'macOS 原生 AppKit · 浅色与深色', 'images': [f'gallery/{tray["light"]}', f'gallery/{tray["dark"]}']})
    elif tray.get('png'):
        items.append({'id': 'gallery/tray', 'name': '菜单栏面板', 'see': 'macOS 原生面板', 'images': [f'gallery/{tray["png"]}']})
    if tray.get('heavy_light') and tray.get('heavy_dark'):
        items.append({'id': 'gallery/tray-heavy', 'name': '菜单栏面板 · 高负载压测', 'see': '6 并发请求截断 + 6 供应商预警排序 + 长模型名截断', 'images': [f'gallery/{tray["heavy_light"]}', f'gallery/{tray["heavy_dark"]}']})
    if tray.get('idle_light') and tray.get('idle_dark'):
        items.append({'id': 'gallery/tray-idle', 'name': '菜单栏面板 · 空闲静默态', 'see': '真实隔离网关空闲态（无虚拟数据）· 浅色与深色', 'images': [f'gallery/{tray["idle_light"]}', f'gallery/{tray["idle_dark"]}']})
    return {'id': 'gallery', 'title': '界面截图', 'items': items} if items else None


def build(out):
    out = pathlib.Path(out)
    groups = [g for g in [*(scene(out, n) for n in ORDER), gallery(out)] if g]
    data = {'round': '', 'look': [g['id'] for g in groups], 'ask': None, **load(out / 'review.json'), 'groups': groups}
    known = {i for g in groups for i in (g['id'], *(p['id'] for p in g['items']))}
    if lost := [i for i in data['look'] if i not in known]:
        print('review.json names parts that are not recorded:', ' '.join(lost))
    text = json.dumps(data, ensure_ascii=False).replace('</', '<\\/')
    (out / 'index.html').write_text((HERE / 'board.html').read_text(encoding='utf-8').replace('/*DATA*/null', text), encoding='utf-8')


if __name__ == '__main__':
    out = pathlib.Path(sys.argv[1])
    if len(sys.argv) > 2:
        name, title, side = sys.argv[2:5]
        film = out / name / 'path.json'
        film.write_text(json.dumps({**load(film), 'title': title, 'side': side}, ensure_ascii=False), encoding='utf-8')
    build(out)
