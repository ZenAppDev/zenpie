"""Change a model: turn an agent on, pick a model and a thinking level, watch a request. Off camera: the hand-written settings come back."""
import re, time

from drive import SETTINGS, Window, ask_claude, claude_model, read, until


with Window(lambda: re.sub(r'zpk_[\w-]+', 'zpk_…', read(SETTINGS))) as w:
    before = read(SETTINGS)
    until(lambda: w.there('@pw:agent-claude'), 15)
    w.film()
    w.part('on', '启用 Claude Code', '首次启用先预览配置变更，再确认启用')
    w.shot('1-start')
    w.go('@pw:agent-claude', .4)
    until(lambda: w.there('@turn-on'), 10)
    w.go('@turn-on', .2)
    w.check('turning Claude Code on writes the gateway into its settings', until(lambda: 'ANTHROPIC_BASE_URL' in read(SETTINGS)) is not None)
    until(lambda: not w.there('[data-panel]'), 5)
    until(lambda: w.there('@model:agent-claude'))
    w.check('the model shown is the one written', claude_model() == 'anthropic/claude-opus-5-6' and 'Opus 5.6' in w.text('@model:agent-claude')[0], claude_model())
    time.sleep(.6)

    w.part('pick', '切换模型', '在列表里直接选')
    w.go('@model:agent-claude', .7)
    w.shot('2-picker')
    w.go('[data-slot="model-picker-content"] >> =Sonnet 5.6', 0)
    took = until(lambda: claude_model() == 'anthropic/claude-sonnet-5-6')
    w.check('picking Sonnet 5.6 reaches the file', took is not None, f'{took} ms')
    w.check('the picker closes and the row shows it', until(lambda: 'Sonnet 5.6' in w.text('@model:agent-claude')[0]) is not None)
    time.sleep(.8)
    w.shot('3-chosen')

    w.part('effort', '调整思考强度', '抽屉在列表旁边打开')
    w.go('@conf:agent-claude', .8)
    w.go('@eff:high', .8)
    w.check('the thinking level is kept', w.is_on('@eff:high'))
    w.shot('4-drawer')
    w.go('@close', .5)

    w.part('busy', '运行状态', '状态行显示当前动作')
    reply = ask_claude()
    w.check('the row shows that it is working', until(lambda: w.there('~连接') or w.there('~思考') or w.there('~回答'), 5) is not None)
    time.sleep(.6)
    w.shot('5-working')
    answer, err = reply.communicate(timeout=20)
    w.check('a request with the chosen model gets an answer', 'message_stop' in answer, err[-200:])
    time.sleep(1)

    w.film_stop()  # turning an agent off is shown in the film of the first run
    w.check('the hand-written comment is kept', 'written by hand, must survive' in read(SETTINGS))
    w.go('@pw:agent-claude', .2)
    until(lambda: read(SETTINGS) == before)
    w.check('turning it off gives back the exact original file', read(SETTINGS) == before, '' if read(SETTINGS) == before else repr(read(SETTINGS)))
