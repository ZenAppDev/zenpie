"""Nothing installed: pick vendors from the official index, see what they need, install, add a key."""
import json, os, time

from drive import HOME, Window, until


def plugins():
    try:
        return sorted(p for p in os.listdir(HOME / '.zenpie/data/plugins') if p.startswith('provider-'))
    except OSError:
        return []


KEY = 'sk-test-not-a-real-key'

with Window(lambda: json.dumps({'装好的供应商插件': plugins()}, ensure_ascii=False, indent=2)) as w:
    until(lambda: w.there('@nav:prov'), 15)
    time.sleep(1)
    w.film()
    w.part('deepseek', '从官方列表安装供应商', '安装前列出所需权限')
    w.go('@nav:prov')
    w.go('@addprov', 1)
    until(lambda: w.there('@v:DeepSeek'), 20)
    w.shot('1-choices')
    w.check('a fresh app offers the official vendors', w.there('@v:DeepSeek') and w.there('@v:Groq'))
    w.check('subscription and local providers are offered too', w.there('@v:ChatGPT Codex') and w.there('@v:Ollama'))
    w.fill('@vendor-search', 'deep')
    w.go('@v:DeepSeek', 0)
    took = until(lambda: w.there('~api.deepseek.com'), 15)
    w.check('what it needs is shown before anything is installed', took is not None and not plugins(), f'{took} ms')
    time.sleep(.8)
    w.shot('2-needs')
    w.go('@get-plugin', 0)
    took = until(lambda: w.there('@key'), 15)
    w.check('installing goes straight on to the key', took is not None and plugins() == ['provider-deepseek'], f'{took} ms')
    w.shot('3-key')
    w.fill('@key', KEY)
    w.go('@add-vendor-submit', 0)
    took = until(lambda: not w.there('[data-panel]') and w.there('.unit >> =密钥无效'), 15)
    w.check('the drawer closes, and the row says that the real vendor refuses a made-up key', took is not None, f'{took} ms')
    time.sleep(.8)
    w.shot('4-refused')

    w.part('plan', '有几种套餐的供应商', '未选择套餐时提示')
    w.go('@addprov', .8)
    w.fill('@vendor-search', '智谱')
    w.go('@v:智谱 GLM / Z.ai', 0)
    until(lambda: w.there('@needs'), 15)
    w.shot('5-glm-needs')
    w.go('@get-plugin', 0)
    until(lambda: w.there('=Coding Plan 国内'), 15)
    time.sleep(.5)
    w.shot('6-plans')
    w.check('plans can be told apart', w.there('=Coding Plan 国内') and w.there('=按量付费 国际'))
    w.fill('@key', KEY)
    w.go('@add-vendor-submit', .6)
    w.check('no plan is guessed', w.there('=请选择套餐'))
    w.shot('7-no-plan')
    w.go('=Coding Plan 国内', .4)
    w.go('@add-vendor-submit', 2.5)
    until(lambda: not w.there('[data-panel]'), 5)
    w.shot('8-glm')
    w.shot('9-list')
    rows = ' '.join(w.text('.unit'))
    w.check('both vendors are in the list', 'DeepSeek' in rows and 'Coding Plan 国内' in rows, rows if 'DeepSeek' not in rows else '')

    w.part('address', '自定义地址', '列表之外的供应商也能添加')
    w.go('@addprov', .8)
    w.go('@any-address', 0)
    until(lambda: w.there('@needs'), 15)
    time.sleep(.6)
    w.shot('10-address-needs')
    w.go('@get-plugin', 0)
    took = until(lambda: w.there('input[aria-label="地址"]'), 15)
    w.check('any address can be typed in too, from an empty form', took is not None and w.value('input[aria-label="地址"]') == '', f'{took} ms')
    time.sleep(.6)
    w.shot('11-address')
    w.go('button[aria-label="返回"]', .8)
