import { useEffect, useState } from 'react';
import { ChevronLeftIcon, SearchIcon } from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Input } from '@/components/panelui/input';
import { AgentPic } from '../art';
import { useIndexOnce } from '../hooks';
import type { UiNewAgent, UiSnapshot } from '../types';
import { Frame, IndexState, Opt, PluginGate } from './PluginGate';
import { Sub } from './shared';

export function NewAgentDrawer({
  snapshot,
  start,
  onSyncIndex,
  onLookInto,
  onConfirmInstall,
  onClearGetting,
  onClose,
}: {
  snapshot: UiSnapshot;
  start?: string;
  onSyncIndex: () => void;
  onLookInto: (id: string) => void;
  onConfirmInstall: () => void;
  onClearGetting: () => void;
  onClose: () => void;
}) {
  const [query, setQuery] = useState('');
  const [chosen, setChosen] = useState<UiNewAgent | null>(
    () => snapshot.newAgents.find((a) => a.id === start) ?? null,
  );
  useIndexOnce(snapshot, onSyncIndex);

  const added = chosen !== null && snapshot.agents.some((a) => a.id === chosen.id);
  useEffect(() => {
    if (!added) return;
    onClose();
    // Wait until the drawer finishes sliding out before clearing getting state, preventing mid-close flicker.
    const timer = window.setTimeout(() => onClearGetting(), 280);
    return () => window.clearTimeout(timer);
  }, [added, onClearGetting, onClose]);

  if (chosen) {
    return (
      <PluginGate
        id={chosen.id}
        paused={chosen.paused}
        snapshot={snapshot}
        onLookInto={onLookInto}
        onConfirmInstall={onConfirmInstall}
        title={
          <span className="flex items-center gap-2">
            <Button
              variant="ghost"
              size="icon-sm"
              aria-label="返回"
              className="-ml-2"
              onClick={() => {
                setChosen(null);
                onClearGetting();
              }}
            >
              <ChevronLeftIcon />
            </Button>
            <AgentPic id={chosen.canonicalId} icon={chosen.icon} w={26} />
            <span className="truncate">{chosen.name}</span>
          </span>
        }
      />
    );
  }

  const q = query.trim().toLowerCase();
  const shown = snapshot.newAgents.filter((a) => `${a.name} ${a.id}`.toLowerCase().includes(q));
  const groups: [string, UiNewAgent[]][] = [
    ['已安装', shown.filter((a) => a.found)],
    ['其他', shown.filter((a) => !a.found)],
  ];

  return (
    <Frame title="添加 Agent">
      <div className="py-1.5">
        <Input.Group size="sm">
          <Input.Addon>
            <SearchIcon className="size-4" />
          </Input.Addon>
          <Input
            autoFocus
            data-t="agent-search"
            placeholder="搜索"
            aria-label="搜索 Agent"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </Input.Group>
      </div>
      {groups.map(([label, list]) =>
        list.length > 0 ? (
          <section key={label}>
            <Sub>{label}</Sub>
            {list.map((a) => (
              <Opt
                key={a.id}
                t={`a:${a.id}`}
                icon={<AgentPic id={a.canonicalId} icon={a.icon} w={24} />}
                end={a.paused ? '已停用' : undefined}
                onClick={() => setChosen(a)}
              >
                {a.name}
              </Opt>
            ))}
          </section>
        ) : null,
      )}
      <IndexState snapshot={snapshot} what=" Agent " onSyncIndex={onSyncIndex} />
      {shown.length === 0 && !snapshot.indexMissing ? (
        <p className="px-1 py-4 text-[13px] text-muted-foreground">无匹配结果</p>
      ) : null}
    </Frame>
  );
}
