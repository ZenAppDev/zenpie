"""First vendor: from an app without one to an agent that uses the new vendor's model."""
import json, time

from drive import SETTINGS, Window, claude_model, gateway, read, until


def vendors():
    saved = gateway().get('plugin_settings', {}).get('provider-custom', {}).get('default', {}).get('instances', {})
    return {k: v.get('base_url') for k, v in saved.items()}


def models():
    return json.dumps(gateway().get('model_visibility', {}), ensure_ascii=False)


def side():
    return json.dumps({'供应商': vendors(), '开放的模型': gateway().get('model_visibility', {}), 'Claude Code 的模型': claude_model()}, ensure_ascii=False, indent=2)


with Window(side) as w:
    until(lambda: w.there('@pw:agent-claude'), 15)
    w.film()
    w.part('add', '填写地址和密钥', '密钥无效时，在该供应商下提示')
    w.go('@nav:prov')
    w.shot('1-empty')
    w.go('@addprov', .8)
    w.shot('2-choices')
    w.go('@any-address', .5)
    w.fill('input[aria-label="名称"]', 'Anthropic')
    w.fill('input[aria-label="地址"]', 'http://127.0.0.1:4700/anthropic')
    w.fill('@key', 'sk-test-wrong')
    w.shot('3-form')
    w.go('@add-vendor-submit', 0)
    took = until(lambda: not w.there('[data-panel]') and w.there('.unit >> =密钥无效'), 8)
    w.check('the drawer closes, and a wrong key is named where the vendor is', took is not None, f'{took} ms')
    time.sleep(.8)
    w.shot('4-wrong')
    w.part('key', '更换密钥', '密钥有效后自动列出模型')
    w.go('@pconf:anthropic', .7)
    w.go('@type-key', .3)
    w.fill('@key', 'sk-test-not-a-real-key')
    w.go('@save-key', 0)
    took = until(lambda: w.there('@offer:anthropic'), 8)
    w.check('the right key brings the models, without turning any on by hand', took is not None, f'{took} ms')
    time.sleep(.8)
    w.shot('5-models')
    w.go('button[aria-label^="删除密钥"]', .6)
    w.go('@close', .5)
    w.part('offer', '停用单个模型', '停用后 Agent 不可选')
    w.go('@offer:anthropic', .6)
    w.shot('6-offers')
    w.go('[role="option"] >> =Haiku 5.5', .2)
    def haiku_closed():
        entry = gateway().get('model_visibility', {}).get('provider-custom/anthropic', {})
        enabled = entry.get('enabled', [])
        return entry.get('mode') == 'allowlist' and 'claude-sonnet-5-6' in enabled and 'claude-haiku-5-5' not in enabled
    until(haiku_closed)
    w.check('closing a model is saved', haiku_closed(), models())
    w.key('Escape')
    w.shot('7-list')

    w.part('use', '分配给 Agent', '新供应商立即可选')
    w.go('@nav:agents', .5)
    w.go('@pw:agent-claude', .4)
    until(lambda: w.there('@turn-on'), 10)
    w.go('@turn-on', .2)
    until(lambda: not w.there('[data-panel]'), 5)
    took = until(lambda: claude_model() == 'anthropic/claude-opus-5-6')
    w.check('an agent can use the vendor right away', took is not None, f'{took} ms')
    w.go('@model:agent-claude', .7)
    w.shot('8-picker')
    inside = '[data-slot="model-picker-content"] >> '
    w.check('a closed model is not offered to agents', w.there(inside + '=Sonnet 5.6') and not w.there(inside + '=Haiku 5.5'))
    w.key('Escape')

    w.part('remove', '删除和撤销', '撤销前可恢复，超时后删除')
    w.go('@nav:prov', .7)
    w.go('@pconf:anthropic', .7)
    w.shot('9-drawer')
    w.go('@remove-vendor', .8)
    w.shot('10-deleted')
    w.check('a deleted vendor leaves the list but not yet the disk', not w.there('@pconf:anthropic') and 'anthropic' in vendors())
    w.go('=撤销', .8)
    time.sleep(6)
    w.check('undo brings it back for good', w.there('@pconf:anthropic') and 'anthropic' in vendors())
    w.go('@pconf:anthropic', .6)
    w.go('@remove-vendor', .3)
    took = until(lambda: not vendors(), 12)
    w.check('without undo it is deleted', took is not None, f'{took} ms')
    time.sleep(.8)
    w.shot('11-end')
