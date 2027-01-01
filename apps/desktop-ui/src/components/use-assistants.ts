import { useCallback, useEffect, useRef, useState } from 'react';
import { bridge } from '../bridge';
import { issueName, type AssistantRequest, type AssistantSnapshot } from '../assistants';

/** Poll only while this local view is mounted. Never let an old poll replace a command's result. */
export function useAssistants() {
  const [snapshot, setSnapshot] = useState<AssistantSnapshot | null>(null);
  const [busy, setBusy] = useState<AssistantRequest | null>(null);
  const [failure, setFailure] = useState<ReturnType<typeof issueName> | null>(null);
  const [pairing, setPairing] = useState<{ pid: number; code: string } | null>(null);
  const inFlight = useRef<{ sequence: number; request: AssistantRequest | null }>({ sequence: 0, request: null });

  const send = useCallback(async (request: AssistantRequest, silent = false) => {
    const active = inFlight.current;
    if (active.request && (silent || active.request.action !== 'status')) return;
    const id = ++active.sequence;
    active.request = request;
    if (!silent) {
      setBusy(request);
      setFailure(null);
      setPairing(null);
    }
    try {
      const result = await bridge.assistants(request);
      if (id !== active.sequence) return;
      if (!result) throw Error('unavailable');
      if ('code' in result) {
        if (request.action === 'pair' && !document.hidden) {
          setPairing({ pid: result.pid, code: result.code });
        }
        return;
      }
      setSnapshot(result);
      setFailure((prev) => (prev === 'unavailable' ? null : prev));
      setPairing((prev) => (prev?.pid === result.browser.pid ? prev : null));
      return result;
    } catch (error) {
      if (id !== active.sequence) return;
      setFailure(issueName(error));
      setPairing(null);
      if (request.action === 'status') setSnapshot(null);
    } finally {
      if (id === active.sequence) {
        active.request = null;
        setBusy(null);
      }
    }
  }, []);

  useEffect(() => {
    const active = inFlight.current;
    const refresh = () => {
      if (!document.hidden) void send({ action: 'status' }, true);
      else setPairing(null);
    };
    const initial = window.setTimeout(() => void send({ action: 'status' }, true), 0);
    const timer = window.setInterval(refresh, 5000);
    document.addEventListener('visibilitychange', refresh);
    return () => {
      active.sequence++;
      active.request = null;
      window.clearTimeout(initial);
      window.clearInterval(timer);
      document.removeEventListener('visibilitychange', refresh);
    };
  }, [send]);

  useEffect(() => {
    if (!pairing) return;
    const clear = () => setPairing(null);
    const escape = (event: KeyboardEvent) => {
      if (event.key === 'Escape') clear();
    };
    const timer = window.setTimeout(clear, 30000);
    window.addEventListener('keydown', escape);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener('keydown', escape);
    };
  }, [pairing]);

  return { snapshot, busy, failure, send, pairing, hidePairing: () => setPairing(null), setFailure };
}
