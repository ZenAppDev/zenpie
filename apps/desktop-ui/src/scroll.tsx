/* The thing you pressed stays under your finger.
   When content above or below it grows or shrinks, the browser may clamp or shift the scroll position (layout shift).
   This box puts the pressed element back before the next paint, and lends blank space at the end when there is too little content left. */
import { useLayoutEffect, useRef, type ReactNode } from 'react';
import { ScrollArea } from '@/components/panelui/scroll-area';

export function Scroll({ className, inset = '', at, children }: { className?: string; /** The padding around what scrolls. */ inset?: string; at: string; children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null), body = useRef<HTMLDivElement>(null), pad = useRef<HTMLDivElement>(null), held = useRef<{ el: Element; top: number; until: number } | null>(null);
  useLayoutEffect(() => {
    const b = box.current!, c = body.current!, p = pad.current!, top = (e: Element) => e.getBoundingClientRect().top;
    const lend = (scroll: number) => Math.max(0, Math.ceil(scroll + b.clientHeight - c.offsetHeight));
    const press = (e: Event) => { const el = (e.target as Element).closest('button, a, label, input, [role]'); held.current = el && c.contains(el) ? { el, top: top(el), until: performance.now() + 700 } : null; };
    const settle = () => {
      const h = held.current; if (!h || !h.el.isConnected || performance.now() > h.until) return;
      const want = Math.max(0, b.scrollTop + top(h.el) - h.top);
      p.style.height = `${lend(want)}px`; b.scrollTop = want;
    };
    /* Give the blank space back as the reader scrolls up. */
    const give = () => { const now = p.offsetHeight; if (now) p.style.height = `${Math.min(now, lend(b.scrollTop))}px`; };
    const drop = () => { held.current = null; };
    const away = (e: Event) => { if (!b.contains(e.target as Node)) drop(); };
    const watch = new ResizeObserver(settle); document.addEventListener('click', away, true); watch.observe(c);
    b.addEventListener('click', press, true); b.addEventListener('scroll', give, { passive: true }); b.addEventListener('wheel', drop, { passive: true });
    return () => { watch.disconnect(); document.removeEventListener('click', away, true); b.removeEventListener('click', press, true); b.removeEventListener('scroll', give); b.removeEventListener('wheel', drop); };
  }, []);
  /* A different list starts at its top. */
  useLayoutEffect(() => { held.current = null; pad.current!.style.height = '0px'; box.current!.scrollTop = 0; }, [at]);
  return (
    <ScrollArea.Root className={className}>
      <ScrollArea.Viewport ref={box} data-scroll className={`[overflow-anchor:none] ${inset}`}>
        <ScrollArea.Content style={{ minWidth: 0 }}>
          <div ref={body} className="flow-root">{children}</div>
          <div ref={pad} aria-hidden />
        </ScrollArea.Content>
      </ScrollArea.Viewport>
      <ScrollArea.Scrollbar />
    </ScrollArea.Root>
  );
}
