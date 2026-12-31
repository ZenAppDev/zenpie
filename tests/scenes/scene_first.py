"""First run: nothing installed, and the user already has a relay of their own in Claude Code's settings."""
import os, re, time

from drive import HOME, SETTINGS, Window, ask_claude, claude_model, read, until



def plugins():
    try:
        return sorted(p for p in os.listdir(HOME / '.zenpie/data/plugins') if not p.startswith('.') and p != 'auto-update-state.json')
    except OSError:
        return []


with Window(lambda: re.sub(r'zpk_[\w-]+', 'zpk_…', read(SETTINGS))) as w:
    before = read(SETTINGS)
    w.film()
    w.part('found', '第一次打开', '列出本机已安装的 Agent')
    took = until(lambda: w.there('@add:agent-claude'), 20)
    w.check('the first page names the agents this machine has', took is not None and w.there('@add:agent-codex'), f'{took} ms')
    w.shot('1-empty')
    time.sleep(1.5)
    w.part('add', '添加 Claude Code', '安装前列出所需权限，点开看具体条目')
    w.go('@add:agent-claude', 0)
    took = until(lambda: w.there('@needs'), 20)
    time.sleep(.8)
    w.check('what it may do is said in plain words', took is not None and w.there('~停用后自动还原'), f'{took} ms')
    w.shot('2-plain')
    w.go('@need:write', .6)
    w.check('the files it touches are one click further, before anything is installed', w.there('=~/.claude/settings.json') and not plugins())
    w.shot('2-needs')
    w.go('@get-plugin', 0)
    took = until(lambda: w.there('@pw:agent-claude') and not w.there('[data-panel]'), 30)
    w.check('the agent joins the list and the drawer closes', took is not None, f'{took} ms')
    until(lambda: 'protocol-bridge' in plugins(), 20)
    w.check('the protocol plugin came along', 'protocol-bridge' in plugins(), ' '.join(plugins()))
    w.check('installing alone changes no settings', read(SETTINGS) == before)
    w.shot('3-added')

    w.part('vendor', '没有供应商时启用 Agent', '先添加供应商，完成后进入变更预览再启用')
    w.go('@pw:agent-claude', .8)
    w.check('without a vendor it asks for one instead of writing', w.there('=添加后将预览并启用 Claude Code') and read(SETTINGS) == before)
    w.shot('4-asks-vendor')
    w.go('@any-address', 0)
    w.go('@get-plugin', 0)
    until(lambda: w.there('input[aria-label="地址"]'), 30)
    w.fill('input[aria-label="名称"]', 'Anthropic')
    w.fill('input[aria-label="地址"]', 'http://127.0.0.1:4700/anthropic')
    w.fill('@key', 'sk-test-not-a-real-key')
    w.shot('5-form')
    w.go('@add-vendor-submit', 0)
    took = until(lambda: w.there('[data-panel="agent"]') and w.there('@turn-on') and w.there('@changes'), 15)
    w.check('after adding a vendor it previews changes before writing', took is not None and read(SETTINGS) == before, f'{took} ms')
    w.go('@turn-on', 0)
    took = until(lambda: '127.0.0.1:4625' in read(SETTINGS), 15)
    w.check('confirming turns the agent on with the new model', took is not None and claude_model() == 'anthropic/claude-opus-5-6', f'{took} ms, {claude_model()}')
    until(lambda: w.is_on('@pw:agent-claude') and not w.there('[data-panel]'))
    time.sleep(.8)
    w.shot('6-on')

    answer, err = ask_claude().communicate(timeout=30)
    w.check('a request gets an answer', 'message_stop' in answer, err[-200:])

    w.part('changes', '查看配置文件变更', '先看改了哪几项，再看原始差异。密钥不显示')
    w.go('@conf:agent-claude', 0)
    w.go('@fold:changes', 0)
    took = until(lambda: w.there('@changes'), 10)
    w.go('@file:~/.claude/settings.json', .8)
    settings = ' '.join(w.text('[data-setting="edit"]'))
    w.check('a replaced setting shows both values', took is not None and 'relay.example.com' in settings and '127.0.0.1:4625' in settings, f'{took} ms')
    w.check('a setting that stays the same is not listed', 'MY_OWN' not in ' '.join(w.text('[data-setting]')))
    w.shot('7-changes')
    w.go('@diff:lines', .8)
    lines = ' '.join(w.text('[data-line]'))
    w.check('the lines can be read too', '127.0.0.1:4625' in lines and w.there('[data-line="del"]'))
    w.check('no key is shown', not any(key in settings + lines for key in ('zpk_', 'sk-')))
    w.shot('7-lines')
    w.go('@close', .5)

    w.part('off', '停用 Agent，配置文件还原', '原有内容逐字还原并给出回执')
    w.go('@pw:agent-claude', .2)
    until(lambda: read(SETTINGS) == before)
    w.check('turning it off gives back the relay byte for byte', read(SETTINGS) == before, '' if read(SETTINGS) == before else repr(read(SETTINGS)))
    took = until(lambda: w.there('~原始配置已还原'), 5)
    w.check('turning it off shows a restore confirmation receipt', took is not None, f'{took} ms')
    time.sleep(.8)
    w.shot('8-off')
