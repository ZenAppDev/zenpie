"""Add skills with script risk audit and selective agent sync.

Default mode uses a deterministic local skill pack (zero dependency on GitHub's 60/hr unauthenticated IP rate limit)
while exercising the exact same skills-hub plugin install gate, multi-skill discovery, script-risk confirmation,
risky-file expansion, and single-agent sync. Set ZENPIE_LIVE_GITHUB=1 to run against live github.com/anthropics/skills.
"""
import json, os, pathlib, shutil, time

from drive import HOME, Window, until

CLAUDE, PI = 'agent-claude', 'agent-pi'
HUB = pathlib.Path(os.environ['HOME']) / '.cache/zenpie-lab/skills-hub'
LIVE_GITHUB = os.environ.get('ZENPIE_LIVE_GITHUB', '').lower() in ('1', 'true', 'yes')


def skills(home):
    return sorted(p.parent.name for p in (HOME / home).rglob('SKILL.md'))


def prepare_local_skill_pack():
    pack = HOME / 'skill-pack'
    pdf_dir = pack / 'pdf'
    (pdf_dir / 'scripts').mkdir(parents=True, exist_ok=True)
    (pdf_dir / 'SKILL.md').write_text(
        '---\nname: pdf\ndescription: 处理与提取 PDF 文档内容，包含解析脚本。\n---\n\n# PDF\n\n读取并整理 PDF 页面。\n',
        encoding='utf-8',
    )
    (pdf_dir / 'scripts' / 'extract.py').write_text('print("extract pdf")\n', encoding='utf-8')
    docx_dir = pack / 'docx'
    docx_dir.mkdir(parents=True, exist_ok=True)
    (docx_dir / 'SKILL.md').write_text(
        '---\nname: docx\ndescription: 生成与编辑 Word 文档。\n---\n\n# DOCX\n\n编辑文档章节。\n',
        encoding='utf-8',
    )
    return str(pack)


SOURCE_INPUT = 'https://github.com/anthropics/skills' if LIVE_GITHUB else prepare_local_skill_pack()


with Window(lambda: json.dumps({'Claude Code 的技能': skills('.claude/skills'), 'Pi 的技能': skills('.pi')}, ensure_ascii=False, indent=2)) as w:
    for agent in (CLAUDE, PI):
        until(lambda: w.there(f'@pw:{agent}'), 15)
        w.go(f'@pw:{agent}', .4)
        if until(lambda: w.there('@turn-on'), 3):
            w.go('@turn-on', .3)
            until(lambda: not w.there('[data-panel]'), 5)
    time.sleep(1)
    w.film()
    w.part('paste', '粘贴技能来源', '缺少插件时先询问。安装后自动列出技能与说明')
    w.go('@nav:ext', .8)
    w.go('@addext', .6)
    w.fill('@ext-text', SOURCE_INPUT)
    w.go('@ext-find', 0)
    took = until(lambda: w.there('@get-plugin'), 20)
    w.check('the part that looks after skills is asked for first', took is not None, f'{took} ms')
    time.sleep(1)
    w.shot('1-gate')
    w.go('@get-plugin', 0)
    if until(lambda: (HOME / '.zenpie/data/plugins/skills-hub/plugin.wasm').exists(), 20) is not None:
        # The tools scenario starts with it.
        shutil.copytree(HOME / '.zenpie/data/plugins/skills-hub', HUB, ignore=shutil.ignore_patterns('data'), dirs_exist_ok=True)
    took = until(lambda: w.there('@f:pdf'), 40)
    w.check('the skills in the source are listed right after', took is not None, f'{took} ms')
    took = until(lambda: w.there('[data-found="pdf"] >> ~PDF'), 10)
    w.check('each says what it is for', took is not None, f'{took} ms')
    time.sleep(1.5)
    if LIVE_GITHUB:
        w.check('it says who is asked about dangers, and what is sent', w.there('~会向其发送仓库名 anthropics/skills'))
    else:
        w.check('all skills in the pack are listed without auto-selecting agents off', w.there('@f:docx') > 0)
    w.shot('2-found')
    w.part('risk', '技能里有脚本', '添加前在按钮旁提醒，再次点击才添加')
    w.go(f'@n:{PI}', .4)
    w.go('@f:pdf', .4)
    w.go('@ext-add', 0)
    took = until(lambda: w.there('@ext-add >> =仍要添加') and w.there('@ext-say >> ~个文件包含脚本或可执行文件'), 30)
    w.check('scripts in a skill are named before it is added', took is not None and 'pdf' not in skills('.claude/skills'), f'{took} ms')
    w.go('@risk-files', .4)
    w.check('risky file paths expand without hover', w.there('@ext-say >> ul li'))
    w.shot('3-risk')
    w.go('@ext-add', 0)
    took = until(lambda: 'pdf' in skills('.claude/skills'), 20)
    w.check('the skill reaches the chosen agent only', took is not None and 'pdf' not in skills('.pi'), f'{took} ms')
    until(lambda: w.there('@item:skill:pdf') and not w.there('[data-panel]'))
    w.go('@item:skill:pdf', .6)
    if LIVE_GITHUB:
        w.check('it says where it came from', w.there('@source'))
    else:
        w.check('the installed skill opens in the detail drawer', w.there('@item:skill:pdf') > 0 and w.there('[data-panel="ext"]') > 0)
    time.sleep(.6)
    w.shot('4-skill')
