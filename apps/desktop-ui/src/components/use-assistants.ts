import { useCallback, useEffect, useRef, useState } from 'react';
import { bridge } from '../bridge';
import {
  isStaleIssue,
  issueName,
  shouldClearFailureOnStatus,
  shouldClearSnapshotOnStatusError,
  supportedCompanions,
  type AssistantFailureContext,
  type AssistantKind,
  type AssistantRequest,
  type AssistantSnapshot,
  type IssueName,
} from '../assistants';
import type { UiInstalledPlugin } from '../types';
import { FLOATING_OVERLAY_SELECTOR } from '../drawer-state';

/** Probe once per set of eligible plugins, never once per row or per desktop snapshot. */
export function useCompanionSupport(plugins: UiInstalledPlugin[]) {
  const scope = plugins.filter((p) => p.companion).map((p) => p.id + '@' + p.version).join(',');
  const [verified, setVerified] = useState<{ scope: string; kinds: AssistantKind[] } | null>(null);
  useEffect(() => {
    if (!scope) return;
    let current = true;
    void bridge.assistants({ action: 'status' }).then(
      (result) => {
        if (current) setVerified({ scope, kinds: supportedCompanions(result) });
      },
      () => {
        if (current) setVerified(null);
      },
    );
    return () => {
      current = false;
      setVerified(null);
    };
  }, [scope]);
  return scope && verified?.scope === scope ? verified.kinds : [];
}

/** The gateway owns the processes. A slow poll must never overwrite a newer command. */
export function useAssistant(kind: AssistantKind, open: boolean) {
  const [snapshot, setSnapshot] = useState<AssistantSnapshot | null>(null);
  const [busy, setBusy] = useState<AssistantRequest['action'] | null>(null);
  const [failure, setFailureState] = useState<IssueName | null>(null);
  const [pairing, setPairing] = useState<{ pid: number; code: string } | null>(null);
  const snapshotRef = useRef<AssistantSnapshot | null>(null);
  const failureRef = useRef<AssistantFailureContext | null>(null);
  const inFlight = useRef<{ sequence: number; action: AssistantRequest['action'] | null }>({ sequence: 0, action: null });

  const setFailure = useCallback(
    (next: IssueName | null) => {
      if (next === null) {
        failureRef.current = null;
      } else {
        const current = snapshotRef.current?.[kind];
        failureRef.current = {
          issue: next,
          running: current?.running ?? null,
          pid: current?.pid ?? null,
          digest: current?.digest ?? null,
          stateIssue: current?.issue ?? null,
        };
      }
      setFailureState(next);
    },
    [kind],
  );

  const hidePairing = useCallback(() => {
    const active = inFlight.current;
    if (active.action === 'pair') {
      active.sequence++;
      active.action = null;
      setBusy(null);
    }
    setPairing(null);
  }, []);

  const send = useCallback(async function dispatch(request: AssistantRequest, silent = false) {
    const active = inFlight.current;
    if (!open || (active.action && (silent || active.action !== 'status'))) return;
    const id = ++active.sequence;
    active.action = request.action;
    let refreshAfter = false;
    if (!silent) {
      setBusy(request.action);
      setFailure(null);
      setPairing(null);
    }
    try {
      const result = await bridge.assistants(request);
      if (id !== active.sequence) return;
      if (!result) throw Error('unavailable');
      if ('code' in result) {
        if (request.action === 'pair' && request.pid === result.pid && !document.hidden) setPairing(result);
        return;
      }
      if (!result[kind]) throw Error('unavailable');
      snapshotRef.current = result;
      setSnapshot(result);
      if (shouldClearFailureOnStatus(failureRef.current, result[kind])) {
        setFailure(null);
      }
      setPairing((prev) => (prev && result.browser?.running && prev.pid === result.browser.pid ? prev : null));
      return result;
    } catch (error) {
      if (id !== active.sequence) return;
      const issue = issueName(error);
      setFailure(issue);
      setPairing(null);
      if (request.action === 'status') {
        if (shouldClearSnapshotOnStatusError(issue, snapshotRef.current !== null)) {
          snapshotRef.current = null;
          setSnapshot(null);
        }
      } else if (isStaleIssue(issue)) {
        refreshAfter = true;
      }
    } finally {
      if (id === active.sequence) {
        active.action = null;
        setBusy(null);
        if (refreshAfter) void dispatch({ action: 'status' }, true);
      }
    }
  }, [kind, open, setFailure]);

  useEffect(() => {
    if (!open) return;
    const active = inFlight.current;
    const refresh = () => {
      if (document.hidden) hidePairing();
      else void send({ action: 'status' }, true);
    };
    const initial = window.setTimeout(() => void send({ action: 'status' }, true), 0);
    const timer = window.setInterval(refresh, 5000);
    window.addEventListener('blur', hidePairing);
    document.addEventListener('visibilitychange', refresh);
    return () => {
      active.sequence++;
      active.action = null;
      // DrawerHost keeps the leaving panel mounted during its exit transition.
      setPairing(null);
      setBusy(null);
      setFailure(null);
      window.clearTimeout(initial);
      window.clearInterval(timer);
      window.removeEventListener('blur', hidePairing);
      document.removeEventListener('visibilitychange', refresh);
    };
  }, [hidePairing, open, send, setFailure]);

  useEffect(() => {
    if (!pairing) return;
    const escape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || document.querySelector(FLOATING_OVERLAY_SELECTOR)) return;
      event.preventDefault();
      hidePairing();
    };
    const timer = window.setTimeout(hidePairing, 30000);
    document.addEventListener('keydown', escape, true);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener('keydown', escape, true);
    };
  }, [pairing, hidePairing]);

  return { snapshot, busy, failure, send, pairing: open ? pairing : null, hidePairing, setFailure };
}
