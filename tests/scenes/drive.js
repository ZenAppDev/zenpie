// Runs inside the real window and carries out what drive.py asks, one instruction at a time.
(async () => {
  if (window.__drive) return;
  window.__drive = true;
  const invoke = window.__TAURI_INTERNALS__.invoke;
  const call = (cmd, args = {}) => invoke('dispatch', { cmd, args });
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  // On macOS, a background ZENPIE_NO_FOCUS window occluded behind the user's active window
  // has document.hidden === true, which causes WKWebView to pause requestAnimationFrame and
  // CSS transitions (freezing drawers and Base UI starting-style toasts off-screen).
  // Keep rAF and transitions moving deterministically while occluded, without altering visible runs.
  const origRAF = window.requestAnimationFrame.bind(window);
  const origCancelRAF = window.cancelAnimationFrame.bind(window);
  let nextFakeId = 1;
  const pendingRaf = new Map();
  const occludedStyle = document.createElement('style');
  occludedStyle.id = '__drive-occluded';
  occludedStyle.textContent = '*, *::before, *::after { transition-duration: 0s !important; transition-delay: 0s !important; }';
  const syncOcclusion = () => {
    if (document.hidden) {
      if (!occludedStyle.isConnected) document.head.appendChild(occludedStyle);
      for (const anim of document.getAnimations?.() ?? []) {
        try { anim.finish(); } catch {}
      }
      for (const [id, entry] of [...pendingRaf.entries()]) {
        if (entry.kind === 'raf') {
          origCancelRAF(entry.raw);
          pendingRaf.set(id, {
            kind: 'timer',
            raw: setTimeout(() => { pendingRaf.delete(id); entry.cb(performance.now()); }, 16),
            cb: entry.cb,
          });
        }
      }
    } else if (occludedStyle.isConnected) {
      occludedStyle.remove();
    }
  };
  window.requestAnimationFrame = (cb) => {
    const id = nextFakeId++;
    if (document.hidden) {
      pendingRaf.set(id, {
        kind: 'timer',
        raw: setTimeout(() => { pendingRaf.delete(id); cb(performance.now()); }, 16),
        cb,
      });
    } else {
      pendingRaf.set(id, {
        kind: 'raf',
        raw: origRAF((ts) => { pendingRaf.delete(id); cb(ts); }),
        cb,
      });
    }
    return id;
  };
  window.cancelAnimationFrame = (id) => {
    const entry = pendingRaf.get(id);
    if (!entry) return origCancelRAF(id);
    pendingRaf.delete(id);
    if (entry.kind === 'timer') clearTimeout(entry.raw);
    else origCancelRAF(entry.raw);
  };
  document.addEventListener('visibilitychange', syncOcclusion);
  syncOcclusion();
  const shown = (e) => {
    const r = e.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && getComputedStyle(e).visibility !== 'hidden';
  };
  const words = (e) => (e.innerText || e.textContent || '').trim();

  // `@x` is data-t="x", `=x` the innermost element that reads exactly x, `~x` one that contains x,
  // anything else is CSS. `a >> b` looks for b inside a.
  const find = (sel) => {
    let roots = [document];
    for (const part of sel.split(' >> ')) {
      const pick = (root) => {
        if (part[0] === '@') return [...root.querySelectorAll(`[data-t="${CSS.escape(part.slice(1))}"]`)];
        if (part[0] !== '=' && part[0] !== '~') return [...root.querySelectorAll(part)];
        const text = part.slice(1);
        const hit = (e) => (part[0] === '=' ? words(e) === text : words(e).includes(text));
        return [...root.querySelectorAll('body *')].concat(root === document ? [] : [...root.querySelectorAll('*')])
          .filter((e) => hit(e) && ![...e.children].some(hit))
          // A label inside a button has no box of its own (`display: contents`); its button has.
          .map((e) => { while (e && !shown(e)) e = getComputedStyle(e).display === 'contents' ? e.parentElement : null; return e; })
          .filter((e, i, all) => e && all.indexOf(e) === i);
      };
      roots = roots.flatMap(pick).filter(shown);
    }
    return roots;
  };
  const one = (sel) => {
    const all = find(sel);
    if (!all.length) throw new Error(`not on screen: ${sel}`);
    return all[0];
  };
  const middle = (e) => {
    const r = e.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
  };
  const at = async (sel) => {
    for (let attempt = 0; attempt < 5; attempt++) {
      if (window.__driveOverlayBusy) await sleep(40);
      const e = one(sel);
      e.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      await sleep(30);
      if (e.isConnected && shown(e)) return { e, ...middle(e) };
      await sleep(50);
    }
    const e = one(sel);
    return { e, ...middle(e) };
  };
  const fire = (e, type, x, y, extra = {}) => {
    const Kind = type.startsWith('pointer') ? PointerEvent : MouseEvent;
    e.dispatchEvent(new Kind(type, {
      bubbles: true, cancelable: true, composed: true, view: window, clientX: x, clientY: y,
      pointerId: 1, pointerType: 'mouse', isPrimary: true, button: 0, ...extra,
    }));
  };

  let frames = null;
  const film = async () => {
    const start = performance.now();
    while (frames) {
      const list = frames;
      const t = (performance.now() - start) / 1000;
      const name = `frame-${String(list.length).padStart(5, '0')}.png`;
      try {
        await call('verify_capture_png', { name });
        list.push([name, t]);
      } catch {
        await sleep(50);
      }
    }
  };

  const verbs = {
    async move({ sel }) {
      const { e, x, y } = await at(sel);
      const top = document.elementFromPoint(x, y) ?? e;
      for (const type of ['pointerover', 'pointermove', 'mouseover', 'mousemove']) fire(top, type, x, y);
      return { x, y };
    },
    async click({ sel }) {
      const { e, x, y } = await at(sel);
      const top = document.elementFromPoint(x, y);
      if (!top || !(e.contains(top) || top.contains(e) || e.closest('label')?.contains(top))) {
        throw new Error(`covered: ${sel} by ${top && top.outerHTML.slice(0, 160)}`);
      }
      const target = e.contains(top) ? top : e;
      const named = target.closest('button,input,textarea,a,[role]') ?? e;
      const name = named.getAttribute('aria-label') || words(named).split('\n')[0] || named.placeholder || '';
      if (target.closest('button')?.disabled) throw new Error(`disabled: ${sel}`);
      fire(target, 'pointermove', x, y);
      fire(target, 'pointerdown', x, y, { buttons: 1 });
      fire(target, 'mousedown', x, y, { buttons: 1, detail: 1 });
      const box = target.closest('input,textarea,button,[tabindex]');
      if (box && !box.disabled) box.focus({ preventScroll: true });
      await sleep(40);
      fire(target, 'pointerup', x, y);
      fire(target, 'mouseup', x, y, { detail: 1 });
      // A drawing (SVG) has no click of its own.
      (target.click ? target : target.closest('button,a,label')).click();
      return { x, y, name };
    },
    async type({ text }) {
      const e = document.activeElement;
      if (!e || !('value' in e)) throw new Error('no text field has the focus');
      const proto = e instanceof HTMLTextAreaElement ? HTMLTextAreaElement : HTMLInputElement;
      Object.getOwnPropertyDescriptor(proto.prototype, 'value').set.call(e, e.value + text);
      e.dispatchEvent(new InputEvent('input', { bubbles: true, data: text, inputType: 'insertText' }));
    },
    async key({ key }) {
      const e = document.activeElement ?? document.body;
      for (const type of ['keydown', 'keyup']) e.dispatchEvent(new KeyboardEvent(type, { key, code: key, bubbles: true, cancelable: true }));
    },
    // What the system sends when files are dragged over the window and let go.
    async drop({ paths, over }) {
      const send = (event) => invoke('plugin:event|emit', { event, payload: { paths, position: { x: 700, y: 360 } } });
      await send('tauri://drag-enter');
      await sleep(over);
      await send('tauri://drag-drop');
    },
    async find({ sel }) {
      const all = find(sel);
      return { value: all[0]?.value ?? null, count: all.length, text: all.slice(0, 40).map(words), ready: all.length > 0 && !all[0].closest('button')?.disabled, checked: all.map((e) => e.getAttribute('aria-checked') ?? e.getAttribute('aria-selected')) };
    },
    async overlay({ patch }) {
      if (!window.__driveOverlayHook) {
        window.__driveOverlayHook = true;
        window.__driveOverlay = null;
        window.__driveOverlayBusy = false;
        const listen = window.__TAURI_INTERNALS__.transformCallback((ev) => {
          if (!window.__driveOverlay || window.__driveOverlayBusy) return;
          if (ev?.payload?.__overlayApplied) return;
          window.__driveOverlayBusy = true;
          void invoke('plugin:event|emit', {
            event: 'zenpie:snapshot',
            payload: { ...ev.payload, ...window.__driveOverlay, __overlayApplied: true },
          }).finally(() => { window.__driveOverlayBusy = false; });
        });
        await invoke('plugin:event|listen', { event: 'zenpie:snapshot', target: { kind: 'Any' }, handler: listen });
      }
      window.__driveOverlay = patch || null;
      const now = await call('ui_ready');
      await invoke('plugin:event|emit', {
        event: 'zenpie:snapshot',
        payload: patch ? { ...now, ...patch, __overlayApplied: true } : now,
      });
      await sleep(80);
    },
    async shot({ name }) { await call('verify_capture_png', { name }); },
    async record() { frames = []; void film(); },
    async stop() { const done = frames ?? []; frames = null; await sleep(400); return { frames: done }; },
    async exit() { setTimeout(() => call('verify_exit'), 50); },
  };

  let n = 0;
  for (;;) {
    const command = await call('verify_next', { after: n });
    n = command.n;
    let reply;
    try {
      reply = { n, ok: true, ...(await verbs[command.do](command)) };
    } catch (err) {
      reply = { n, ok: false, error: String(err) };
    }
    await call('verify_write_json', { name: 'drive-reply.json', data: reply });
  }
})();
