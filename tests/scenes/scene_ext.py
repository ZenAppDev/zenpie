"""Tools: rules, an MCP server from a command, dropped files, a kit, and what happens when an agent is turned off."""
import json, re, time, urllib.request, zipfile

from drive import HERE, HOME, Window, read, until

RULES = HOME / '.claude/CLAUDE.md'
OWN = '# 我自己的规则\n\n提交前先跑测试。\n'
CLAUDE, PI = 'agent-claude', 'agent-pi'
SERVER, SKILL = 'mcp:mcp-server-py', 'skill:word-check'
COMMAND = f'python3 {HERE / "mcp_server.py"}'


def skills(home):
    return sorted(p.parent.name for p in (HOME / home).rglob('SKILL.md'))


def tools():
    """The tools Claude Code gets when it asks the address in its own settings."""
    server = json.loads(read(HOME / '.claude.json') or '{}').get('mcpServers', {}).get('zenpie')
    if not server:
        return []
    ask = urllib.request.Request(server['url'], json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': 'tools/list'}).encode(),
                                 {'content-type': 'application/json', 'accept': 'application/json, text/event-stream', **server.get('headers', {})})
    text = urllib.request.urlopen(ask, timeout=10).read().decode()
    return sorted(set(re.findall(r'"name":\s*"([^"]+)"', text)))


def dropped():
    """What people have in their downloads: a skill as an archive, and an MCP server as a bundle with a form."""
    folder = HOME / 'Downloads'
    folder.mkdir(exist_ok=True)
    with zipfile.ZipFile(folder / '会议纪要.zip', 'w') as z:
        z.writestr('meeting-notes/SKILL.md', '---\nname: meeting-notes\ndescription: 把录音稿整理成会议纪要。\n---\n\n# 会议纪要\n\n先列结论，再列待办。\n')
    manifest = {
        'manifest_version': '0.3', 'name': 'word-list', 'display_name': '词表', 'version': '1.0.0', 'description': '查自己的词表。', 'author': {'name': 'Test'},
        'server': {'type': 'python', 'entry_point': 'server.py', 'mcp_config': {'command': 'python3', 'args': ['${__dirname}/server.py'],
                                                                              'env': {'WORDS': '${user_config.folder}', 'WORDS_KEY': '${user_config.key}'}}},
        'tools': [{'name': 'look_up_word', 'description': '查一个词'}],
        'user_config': {'folder': {'type': 'directory', 'title': '词表文件夹', 'description': '放词表的地方', 'required': True},
                        'key': {'type': 'string', 'title': '词表密钥', 'sensitive': True, 'required': True}},
    }
    with zipfile.ZipFile(folder / 'word-list.mcpb', 'w') as z:
        z.writestr('manifest.json', json.dumps(manifest, ensure_ascii=False))
        z.write(HERE / 'mcp_server.py', 'server.py')
    return folder


def kits():
    prefs = json.loads(read(HOME / '.zenpie/config/desktop.json') or '{}')
    # Match DesktopPrefs::load, including older files with top-level kits.
    saved = prefs.get('extra', {}).get('kits', prefs.get('kits', []))
    return {k['name']: k['items'] for k in saved}


def side():
    return json.dumps({'Claude Code 的规则': read(RULES), 'Claude Code 的技能': skills('.claude/skills'), 'Pi 的技能': skills('.pi'),
                       '套件': kits()}, ensure_ascii=False, indent=2)


RULES.write_text(OWN)
DOWNLOADS = dropped()
with Window(side) as w:
    for agent in (CLAUDE, PI):
        until(lambda: w.there(f'@pw:{agent}'), 15)
        w.go(f'@pw:{agent}', .4)
        if until(lambda: w.there('@turn-on'), 3):
            w.go('@turn-on', .3)
            until(lambda: not w.there('[data-panel]'), 5)
    time.sleep(1)
    w.film()
    w.part('rules', '编写全局规则', '写一次，对所有已启用的 Agent 生效。未保存关闭会提醒')
    w.go('@nav:ext', .8)
    w.shot('1-empty')
    w.go('@item:rules:AGENTS.md', .6)
    w.check('shows that existing local rules are preserved', w.there('~本机已有独立规则'))
    w.fill('@rules-text', '用简体中文回答。')
    w.key('Escape', .4)
    w.check('closing unsaved rules warns instead of dropping the draft', w.there('@rules-discard') and w.there('=规则尚未保存'))
    w.go('@rules-save', 0)
    took = until(lambda: '用简体中文回答。' in read(RULES))
    w.check('shared rules reach the agent beside its own', took is not None and '提交前先跑测试。' in read(RULES), f'{took} ms')
    w.check('it says which file they go to', w.there('=~/.claude/CLAUDE.md'))
    time.sleep(.5)
    w.shot('2-rules')
    w.go('header[data-tauri-drag-region]', .5)
    w.check('clicking the main area dismisses the drawer', until(lambda: not w.there('[data-panel]'), 3) is not None)

    w.part('mcp', '粘贴命令，添加 MCP', '缺少插件时先询问。添加前列出要运行的命令')
    w.go('@addext', .8)
    w.shot('3-add')
    w.fill('@ext-text', COMMAND)
    w.go('@ext-find', 0)
    took = until(lambda: w.there('@needs'), 20)
    w.check('what the missing part may do is said before it is installed', took is not None and w.there('~启动本地 MCP 服务器'), f'{took} ms')
    time.sleep(1.2)
    w.shot('4-gate')
    w.go('@get-plugin', 0)
    took = until(lambda: w.there('[data-found="mcp_server.py"]'), 40)
    w.check('after the MCP part is installed the search goes on by itself', took is not None, f'{took} ms')
    w.check('the command and the danger are shown before it is added', w.there(f'~{HERE / "mcp_server.py"}') and w.there('@ext-say >> ~不受 ZenPie 限制'))
    w.check('local MCP defaults to zero agents selected', not w.is_on(f'@n:{CLAUDE}') and not w.is_on(f'@n:{PI}'))
    time.sleep(.6)
    w.go(f'@n:{CLAUDE}', .6)
    w.shot('5-found')
    w.go('@ext-add', 0)
    took = until(lambda: w.there(f'@item:{SERVER}') and not w.there('[data-panel]'), 20)
    w.check('the server joins the list and the drawer closes', took is not None, f'{took} ms')

    w.part('tools', '查看工具详情，手动测试连接并对单个 Agent 停用', '打开详情先看启动命令与风险，点击后再测试连接并获取工具')
    w.go(f'@item:{SERVER}', .6)
    w.check('opening a local MCP drawer does not auto-probe before user consent', w.there('@mcp-try') and not w.there('@mcp-tools'))
    w.go('@mcp-try', 0)
    took = until(lambda: w.there('@mcp-tools >> =look_up_word'), 20)
    w.check('it lists the tools it really has', took is not None and w.there('=list_words'), f'{took} ms')
    time.sleep(.8)
    w.shot('6-mcp')
    w.check('its tools stay out of the way until they are needed', tools() == ['zenpie_call_tool', 'zenpie_find_tools'], ' '.join(tools()))
    w.go('@fold:loading', .3)
    w.go('@lazy:all', 0)
    took = until(lambda: 'look_up_word' in ' '.join(tools()))
    w.check('or are all there from the start', took is not None, ' '.join(tools()))
    time.sleep(.6)
    w.go(f'@u:{CLAUDE}', 0)
    took = until(lambda: 'look_up_word' not in ' '.join(tools()))
    w.check('turned off, the agent does not get them any more', took is not None and not w.is_on(f'@u:{CLAUDE}'), f'{took} ms')
    time.sleep(.6)
    w.go('@close', .5)
    w.shot('7-off')

    w.part('drop-skill', '拖放压缩包', '自动认出里面的技能，不用先选类型')
    w.drop(DOWNLOADS / '会议纪要.zip', hold=0)
    took = until(lambda: w.there('[data-found="meeting-notes"]'), 10)
    w.check('the skill in the archive is found', took is not None, f'{took} ms')
    time.sleep(1)
    w.shot('8-dropped')
    w.go('@ext-add', 0)
    took = until(lambda: 'meeting-notes' in skills('.claude/skills') and 'meeting-notes' in skills('.pi'))
    w.check('it reaches the agents that were chosen', took is not None, f'{took} ms')
    until(lambda: w.there('@item:skill:meeting-notes') and not w.there('[data-panel]'))
    w.go('@item:skill:meeting-notes', .6)
    w.go('@fold:skill-text', .8)
    w.check('the text the agent reads can be read', w.there('~先列结论，再列待办。'))
    w.shot('9-skill')
    w.go('@close', .5)

    w.part('drop-mcpb', '拖放 .mcpb 文件', '所需设置自动生成表单，密钥不显示')
    w.drop(DOWNLOADS / 'word-list.mcpb', hold=0)
    took = until(lambda: w.there('@field:key'), 10)
    w.check('what it needs becomes a form', took is not None and w.there('~待填写：词表文件夹、词表密钥') and not w.ask('find', sel='@ext-add')['ready'], f'{took} ms')
    time.sleep(1)
    w.shot('10-bundle')
    w.fill('@field:folder >> input', str(DOWNLOADS))
    w.fill('@field:key >> input', 'sk-test-words')
    w.go('@ext-add', 0)
    until(lambda: w.there('=词表') and not w.there('[data-panel]'), 15)
    w.go('=词表', .6)
    w.go('@mcp-try', 0)
    took = until(lambda: w.there('@mcp-tools >> =look_up_word'), 30)
    w.check('the bundle runs and lists its tools', took is not None, f'{took} ms')
    w.check('the key is named, not shown', w.there('=WORDS_KEY') and not w.there('~sk-test-words'))
    time.sleep(.8)
    w.shot('11-bundle-added')
    w.go('@close', .5)

    w.part('kit-new', '新建套件', '起名、勾选，完成')
    w.go('@view:all', .5)
    w.go('@kit:new', .6)
    w.fill('@kitname', '写文档')
    w.go(f'@ck:{SKILL}', .3)
    w.go(f'@ck:{SERVER}', .3)
    w.shot('12-new-kit')
    w.go('@kitdone', .6)
    took = until(lambda: kits() == {'写文档': [SKILL, SERVER]})
    w.check('a kit of my own is kept', took is not None, str(kits()))
    w.check('making a kit gives nothing to anyone', 'word-check' not in skills('.claude/skills') + skills('.pi'))
    w.part('kit-give', '对单个 Agent 启用整个套件', '一次全部启用，再单独停用其中一个')
    w.go(f'@kitfor:{PI}', 0)
    took = until(lambda: 'word-check' in skills('.pi'))
    w.check('one click gives all of it to one agent', took is not None and w.is_on(f'@c:{PI}|{SERVER}') and 'word-check' not in skills('.claude/skills'), f'{took} ms')
    time.sleep(.6)
    w.shot('13-kit')
    w.go(f'@c:{PI}|{SERVER}', .5)
    w.check('a part of a kit can be taken off alone', not w.is_on(f'@kitfor:{PI}') and w.is_on(f'@c:{PI}|{SKILL}'))
    w.part('kit-undo', '删除套件并撤销', '里面的工具不受影响')
    w.go('@kitconf', .6)
    w.go('@remove-kit', 1.2)
    w.shot('14-kit-deleted')
    w.go('=撤销', .8)
    w.check('a deleted kit can be brought back', '写文档' in ' '.join(w.text('nav[aria-label="工具分类"]')) and '写文档' in kits())

    w.part('off', '停用 Agent，工具一并移除', '规则和技能一并移除。重新启用后恢复')
    w.go('@view:skill', .5)
    w.go('@nav:agents', .6)
    w.go(f'@pw:{CLAUDE}', 0)
    until(lambda: read(RULES) == OWN and not skills('.claude/skills'))
    w.check('turning the agent off takes the tools away and leaves its own rules', read(RULES) == OWN and not skills('.claude/skills'), repr(read(RULES)))
    time.sleep(1.2)
    w.shot('15-agent-off')
    w.go(f'@pw:{CLAUDE}', 0)
    took = until(lambda: '用简体中文回答。' in read(RULES) and skills('.claude/skills') == ['meeting-notes'])
    w.check('turned on again, it has them back', took is not None, f'{took} ms, {skills(".claude/skills")}')
    time.sleep(1)

    w.part('delete', '删除技能', '6 秒内可撤销。立即关闭窗口也会完成删除')
    w.go('@nav:ext', .6)
    w.go(f'@item:{SKILL}', .6)
    w.go(f'@rm:{SKILL}', 1.2)
    w.shot('16-deleted')
    w.film_stop()
    w.ask('exit', must=False)
    took = until(lambda: w.app.poll() is not None, 10)
    gone = until(lambda: 'word-check' not in skills('.zenpie/data/skills') + skills('.pi'))
    w.check('closing the window at once still finishes the deletion', took is not None and gone is not None,
            f'{took} ms, {skills(".zenpie/data/skills")} {skills(".pi")}')
