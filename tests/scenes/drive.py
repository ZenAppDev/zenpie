"""Drive the real window of an isolated ZenPie from Python: click, type, look, film, and check files on disk."""
import json, os, pathlib, re, subprocess, sys, threading, time

HERE = pathlib.Path(__file__).resolve().parent
LAB = pathlib.Path(os.environ['LAB'])
HOME = LAB / 'home'
SETTINGS = HOME / '.claude/settings.json'
GATEWAY = HOME / '.zenpie/data/gateway.json'


def read(path):
    try:
        return pathlib.Path(path).read_text()
    except OSError:
        return ''


def until(test, limit=6.0):
    """Milliseconds until `test` holds, or None."""
    start = time.time()
    while time.time() - start < limit:
        if test():
            return round((time.time() - start) * 1000)
        time.sleep(.02)
    return None


def claude_model():
    """Plugin versions before 0.0.16 write the model into "env", later ones into "model"."""
    text = read(SETTINGS)
    m = re.search(r'"ANTHROPIC_MODEL":\s*"([^"]+)"', text) or re.search(r'"model":\s*"([^"]+)"', text)
    return m and m.group(1)


SEND = """import sys, urllib.request
r = urllib.request.Request("http://127.0.0.1:4625/v1/messages", sys.argv[2].encode(),
    {"content-type": "application/json", "x-api-key": sys.argv[1], "anthropic-version": "2023-06-01"})
print(urllib.request.urlopen(r).read().decode()[-300:])"""


def ask_claude(*, tools=False):
    """Send what Claude Code would send, with the address, key and model in its settings. Returns the running process."""
    token = (re.findall(r'"ANTHROPIC_AUTH_TOKEN":\s*"([^"]+)"', read(SETTINGS)) or [''])[0]
    body = {'model': claude_model(), 'max_tokens': 64, 'stream': True, 'messages': [{'role': 'user', 'content': 'hi'}]}
    if tools:
        body['tools'] = [{'name': 'mcp__lab__lookup', 'description': 'Find lab records',
                          'input_schema': {'type': 'object', 'properties': {'q': {'type': 'string'}}}}]
        body['messages'] = [
            {'role': 'user', 'content': 'Find the test record'},
            {'role': 'assistant', 'content': [{'type': 'tool_use', 'id': 't1', 'name': 'mcp__lab__lookup', 'input': {'q': 'test'}}]},
            {'role': 'user', 'content': [{'type': 'tool_result', 'tool_use_id': 't1', 'content': 'lab-record-321'}]},
        ]
    return subprocess.Popen([sys.executable, '-c', SEND, token, json.dumps(body)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)


def gateway():
    try:
        return json.loads(read(GATEWAY))
    except ValueError:
        return {}


class Window:
    """`side` returns the text shown beside the film. Use as a context manager: leaving it quits the program."""

    def __init__(self, side=lambda: ''):
        self.bin, self.out, self.side = sys.argv[1], pathlib.Path(sys.argv[2]), side
        self.out.mkdir(parents=True, exist_ok=True)
        for old in list(self.out.glob('*.png')) + list(self.out.glob('drive-*.json')) + list(self.out.glob('scene.mp4')) + list(self.out.glob('path.json')):
            old.unlink()
        self.n, self.checks, self.path, self.files, self.t0, self.filming = 0, [], [], [], time.time(), False
        self.parts, self.steps, self.length = [], [], 0
        env = dict(os.environ, ZENPIE_NO_FOCUS='1', ZENPIE_VERIFY_DIR=str(self.out), ZENPIE_VERIFY_SCRIPT=str(HERE / 'drive.js'),
                   ZENPIE_THEME=os.environ.get('ZENPIE_THEME') or 'light')
        self.app = subprocess.Popen([HERE / 'in-box.sh', self.bin, '--gui'], env=env, stdout=open(self.out / 'app.log', 'w'), stderr=subprocess.STDOUT)

    def __enter__(self):
        self.ask('find', 25, sel='body')
        return self

    def __exit__(self, kind, error, trace):
        if kind:
            print('FAIL the scenario stopped:', error, flush=True)
            self.ask('shot', must=False, name='stopped.png')
        self.film_stop()
        if self.length:
            (self.out / 'path.json').write_text(json.dumps({'length': round(self.length, 2), 'parts': self.parts, 'steps': self.steps,
                                                            'path': self.path, 'files': self.files}, ensure_ascii=False))
        self.ask('exit', must=False)
        try:
            self.app.wait(5)
        except subprocess.TimeoutExpired:
            self.app.kill()
        for left in self.out.glob('drive-*.json'):
            left.unlink()
        print(f'{sum(self.checks)}/{len(self.checks)}', flush=True)
        return True

    def ask(self, verb, limit=15, must=True, **args):
        self.n += 1
        tmp = self.out / 'drive-cmd.tmp'
        tmp.write_text(json.dumps({'n': self.n, 'do': verb, **args}))
        tmp.rename(self.out / 'drive-cmd.json')
        end = time.time() + limit
        while time.time() < end:
            try:
                reply = json.loads(read(self.out / 'drive-reply.json') or '{}')
            except ValueError:
                reply = {}
            if reply.get('n') == self.n:
                if must and not reply['ok']:
                    raise RuntimeError(f'{verb} {args}: {reply["error"]}')
                return reply
            if self.app.poll() is not None:
                break
            time.sleep(.01)
        if must:
            raise RuntimeError(f'{verb} {args}: no answer (program exit code {self.app.poll()})')
        return {'ok': False}

    def check(self, name, ok, detail=''):
        self.checks.append(bool(ok))
        if self.parts:
            self.parts[-1]['checks'].append([name, bool(ok)])
        print(('PASS ' if ok else 'FAIL ') + name, detail, flush=True)

    def there(self, sel):
        return self.ask('find', sel=sel)['count']

    def text(self, sel):
        return self.ask('find', sel=sel)['text']

    def value(self, sel):
        return self.ask('find', sel=sel)['value']

    def is_on(self, sel):
        return self.ask('find', sel=sel)['checked'][:1] == ['true']

    def go(self, sel, hold=.6):
        """Move there, then click, slowly enough to follow on the film."""
        if until(lambda: self.ask('find', sel=sel)['ready'], 20) is None:
            raise RuntimeError(f'not there, or never ready: {sel}')
        for verb, pause in (('move', .6), ('click', 0)):
            r = self.ask(verb, sel=sel)
            self.path.append([round(time.time() - self.t0, 2), r['x'], r['y'], int(verb == 'click')])
            time.sleep(pause)
        self.steps.append([self.path[-1][0], f'点「{r["name"][:80]}」' if r['name'] else '点一下'])
        time.sleep(hold)

    def type(self, text, hold=.3):
        self.ask('type', text=text)
        time.sleep(hold)

    def fill(self, sel, text):
        self.go(sel, .1)
        self.steps[-1][1] = '填密钥' if text.startswith('sk-') else f'填「{text[:80]}」'
        self.type(text)

    def drop(self, *paths, hold=.6):
        """Drag files or folders over the window for a moment and let go."""
        t = round(time.time() - self.t0, 2)
        self.ask('drop', paths=[str(p) for p in paths], over=900)
        self.steps.append([t, '拖入 ' + '、'.join(pathlib.Path(p).name for p in paths)])
        time.sleep(hold)

    def key(self, key, hold=.4):
        self.ask('key', key=key)
        self.steps.append([round(time.time() - self.t0, 2), f'按 {key}'])
        time.sleep(hold)

    def overlay(self, patch):
        """Merge showcase telemetry fields into the live UI snapshot without mutating backend state."""
        self.ask('overlay', patch=patch)

    def shot(self, name):
        self.ask('shot', name=name + '.png')

    def part(self, key, name, see):
        """Start a part of the film that the operator reviews on its own. `see` says what to look at."""
        self.parts.append({'id': key, 'name': name, 'see': see, 't': round(time.time() - self.t0, 2), 'checks': []})

    def film(self):
        self.ask('record')
        self.t0, self.filming = time.time(), True
        self.path, self.steps = [], []

        def watch():
            last = None
            while self.filming:
                now = self.side()
                if now != last:
                    self.files.append([round(time.time() - self.t0, 2), now])
                    last = now
                time.sleep(.05)
        threading.Thread(target=watch, daemon=True).start()
        time.sleep(.5)

    def film_stop(self):
        if not self.filming:
            return
        time.sleep(.8)
        self.filming = False
        self.length = length = time.time() - self.t0
        frames = self.ask('stop', must=False).get('frames') or []
        if frames:
            lines = []
            for (name, t), after in zip(frames, [f[1] for f in frames[1:]] + [length]):
                lines += [f"file '{name}'", f'duration {max(after - t, .02):.3f}']
            listing = self.out / 'frames.txt'
            listing.write_text('\n'.join(lines + [f"file '{frames[-1][0]}'"]))
            subprocess.run(['ffmpeg', '-y', '-loglevel', 'error', '-f', 'concat', '-i', listing, '-vf', 'fps=30,scale=1440:-2', '-c:v', 'libx264',
                            '-pix_fmt', 'yuv420p', '-crf', '20', '-movflags', '+faststart', self.out / 'scene.mp4'], check=False)
            listing.unlink()
            print(f'film {length:.1f} s, {len(frames) / length:.1f} pictures a second')
        for f in self.out.glob('frame-*.png'):
            f.unlink()
