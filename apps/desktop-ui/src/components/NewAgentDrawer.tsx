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
  hiddenAgents,
  onShowAgent,
  onSyncIndex,
  onLookInto,
  onConfirmInstall,
  onClearGetting,
  onClose,
}: {
  snapshot: UiSnapshot;
  start?: string;
  hiddenAgents: string[];
  onShowAgent: (id: string) => void;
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
  const hiddenSet = new Set(hiddenAgents.map((id) => id.toLowerCase()));
  const shown = snapshot.newAgents.filter((a) => `${a.name} ${a.id}`.toLowerCase().includes(q));
  const hiddenInstalled = snapshot.agents.filter(
    (a) => !a.on && hiddenSet.has(a.id.toLowerCase()) && `${a.name} ${a.id}`.toLowerCase().includes(q),
  );
  const detectedVisible = shown.filter((a) => a.found && !hiddenSet.has(a.id.toLowerCase()));
  const hiddenDetected = shown.filter((a) => hiddenSet.has(a.id.toLowerCase()));
  const others = shown.filter((a) => !a.found && !hiddenSet.has(a.id.toLowerCase()));
  const hasHidden = hiddenInstalled.length + hiddenDetected.length > 0;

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
      {detectedVisible.length > 0 ? (
        <section>
          <Sub>已安装</Sub>
          {detectedVisible.map((a) => (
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
      ) : null}
      {hasHidden ? (
        <section>
          <Sub>已隐藏</Sub>
          {hiddenInstalled.map((a) => (
            <div
              key={a.id}
              data-t={`a:${a.id}`}
              className="-mx-3 flex min-h-12 w-[calc(100%+1.5rem)] items-center gap-2 rounded-lg px-3 transition-colors hover:bg-accent"
            >
              <div className="flex min-w-0 flex-1 items-center gap-3 font-medium">
                <AgentPic id={a.canonicalId} icon={a.icon} w={24} />
                <span className="truncate">{a.name}</span>
              </div>
              <Button
                variant="ghost"
                size="sm"
                data-t={`show:${a.id}`}
                className="shrink-0 text-muted-foreground hover:text-foreground"
                onClick={() => onShowAgent(a.id)}
              >
                显示
              </Button>
            </div>
          ))}
          {hiddenDetected.map((a) => (
            <div
              key={a.id}
              className="-mx-3 flex min-h-12 w-[calc(100%+1.5rem)] items-center gap-2 rounded-lg px-3 transition-colors hover:bg-accent"
            >
              <button
                type="button"
                data-t={`a:${a.id}`}
                onClick={() => setChosen(a)}
                className="flex min-w-0 flex-1 items-center gap-3 text-left font-medium"
              >
                <AgentPic id={a.canonicalId} icon={a.icon} w={24} />
                <span className="truncate">{a.name}</span>
              </button>
              <Button
                variant="ghost"
                size="sm"
                data-t={`show:${a.id}`}
                className="shrink-0 text-muted-foreground hover:text-foreground"
                onClick={() => onShowAgent(a.id)}
              >
                显示
              </Button>
            </div>
          ))}
        </section>
      ) : null}
      {others.length > 0 ? (
        <section>
          <Sub>其他</Sub>
          {others.map((a) => (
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
      ) : null}
      <IndexState snapshot={snapshot} what=" Agent " onSyncIndex={onSyncIndex} />
      {shown.length === 0 && hiddenInstalled.length === 0 && !snapshot.indexMissing ? (
        <p className="px-1 py-4 text-[13px] text-muted-foreground">无匹配结果</p>
      ) : null}
    </Frame>
  );
}
