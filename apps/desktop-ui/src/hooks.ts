import { createContext, useCallback, useContext, useEffect, useId, useRef } from 'react';
import { useAsked } from './asked';
import { bridge } from './bridge';
import type { UiAgent, UiSnapshot } from './types';

/** Asks for the plugin index once, when a list that needs it opens. */
export function useIndexOnce(snapshot: UiSnapshot, onSyncIndex: () => void) {
  const asked = useRef(false);
  useEffect(() => {
    if (asked.current || !snapshot.loaded) return;
    asked.current = true;
    if (snapshot.indexMissing && !snapshot.indexLoading) onSyncIndex();
  }, [snapshot.loaded, snapshot.indexMissing, snapshot.indexLoading, onSyncIndex]);
}

/** The files ZenPie changes for an agent. Asked again when its settings change. */
export function useChanges(agent: UiAgent) {
  const settings = [
    agent.on,
    agent.modelId,
    agent.effort,
    agent.yoloMode,
    agent.syncModels,
    agent.syncMcp,
    agent.syncSkills,
    agent.syncRules,
  ];
  return useAsked(`${agent.id}|${settings.join('|')}`, () => bridge.agentChanges(agent.id));
}

/** Tells the shell that a drawer holds text that is not saved. */
export const DraftContext = createContext<(id: string, dirty: boolean) => void>(() => {});

/** Reports a draft while `dirty`. Call what it returns once the draft is saved, before leaving. */
export function useDraft(dirty: boolean): () => void {
  const report = useContext(DraftContext);
  const id = useId();
  useEffect(() => {
    report(id, dirty);
  }, [report, id, dirty]);
  useEffect(() => () => report(id, false), [report, id]);
  return useCallback(() => report(id, false), [report, id]);
}
