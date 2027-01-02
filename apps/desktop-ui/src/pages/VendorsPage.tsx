import { useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  ArrowDownIcon,
  ArrowRightIcon,
  ArrowUpIcon,
  CheckIcon,
  CopyIcon,
  GitBranchIcon,
  PencilIcon,
  PlusIcon,
  ServerIcon,
  Trash2Icon,
} from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Input } from '@/components/panelui/input';
import { Switch } from '@/components/panelui/switch';
import { BrandLogo } from '../art';
import { AddRow, Notice, OfferModelsPicker, Pick, QuotaBar, Seg, Sub, Unit } from '../components/shared';
import { Faces } from '../components/tools';
import { useI18n, type PluralFn, type TranslateFn } from '../i18n';
import { entityScale } from '../row-scale';
import type {
  DrawerState,
  UiDirectModel,
  UiRoute,
  UiRouteCandidate,
  UiSnapshot,
  UiVendorRow,
} from '../types';

export type VendorView = 'vendors' | 'routes';

function vendorState(row: UiVendorRow, t: TranslateFn, plural: PluralFn): { text: string; bad: boolean } {
  if (row.fetchState === 'failed') {
    return { text: row.fetchError || t('vendors.state.fetchFailed'), bad: true };
  }
  if (row.fetchState === 'waiting') {
    if (row.keys.length === 0 && !row.address && !row.keyless) return { text: '', bad: false };
    return { text: t('vendors.state.fetching'), bad: false };
  }
  if (row.keys.length > 0) {
    const isAccount = !row.authMethods.some((m) => m.id === 'api_key');
    return {
      text: plural(
        row.keys.length,
        isAccount
          ? { one: 'vendors.state.accountsOne', other: 'vendors.state.accountsOther' }
          : { one: 'vendors.state.keysOne', other: 'vendors.state.keysOther' },
      ),
      bad: false,
    };
  }
  if (row.keyless) {
    return { text: t('vendors.state.keyless'), bad: false };
  }
  return { text: '', bad: false };
}

function stripSinglePrefix(id: string, scope: string): string {
  const prefix = `${scope}/`;
  return scope && id.startsWith(prefix) && id.length > prefix.length ? id.slice(prefix.length) : id;
}

function candidateQualifiedId(cand: UiRouteCandidate): string {
  if (cand.qualifiedId) return cand.qualifiedId;
  if (cand.target === 'peer' && cand.peerId) {
    return `${cand.peerId}/${cand.model}`;
  }
  if (cand.provider?.startsWith('peer:')) {
    const peerId = cand.provider.slice('peer:'.length);
    return cand.model.startsWith(`${peerId}/`) ? cand.model : `${peerId}/${cand.model}`;
  }
  if (cand.provider) {
    return `${cand.provider}/${cand.model}`;
  }
  return cand.model;
}

function candidateVendorHint(cand: UiRouteCandidate): string {
  if (cand.target === 'peer' || cand.peerId) return cand.model;
  if (cand.provider && !cand.provider.startsWith('peer:')) return cand.provider;
  if (cand.provider?.startsWith('peer:')) {
    const peerPrefix = `${cand.provider.slice('peer:'.length)}/`;
    return cand.model.startsWith(peerPrefix) ? cand.model.slice(peerPrefix.length) : cand.model;
  }
  return cand.model;
}

interface CandidateOption {
  id: string;
  target: 'provider' | 'peer';
  provider: string | null;
  peerId: string | null;
  model: string;
  vendorId: string;
  vendorName: string;
}

function RouteEditor({
  mode,
  initialRoute,
  existingNames,
  candidateOptions,
  marks,
  onCancel,
  onSubmit,
}: {
  mode: 'create' | 'edit';
  initialRoute?: UiRoute;
  existingNames: string[];
  candidateOptions: CandidateOption[];
  marks: Record<string, string>;
  onCancel: () => void;
  onSubmit: (route: UiRoute) => void;
}) {
  const { t } = useI18n();
  const fieldId = useId();
  const [routeId, setRouteId] = useState(initialRoute?.name ?? '');
  const [displayName, setDisplayName] = useState(initialRoute?.displayName ?? '');
  const [strategy, setStrategy] = useState(initialRoute?.strategy ?? 'failover');
  const [candidates, setCandidates] = useState<UiRouteCandidate[]>(
    () => initialRoute?.candidates.map((c) => ({ ...c })) ?? [],
  );
  const [candidateModel, setCandidateModel] = useState('');
  const [formError, setFormError] = useState<string | null>(null);

  const availableChoices = candidateOptions.filter(
    (c) => !candidates.some((cand) => candidateQualifiedId(cand) === c.id),
  );
  const selectedModel = availableChoices.some((c) => c.id === candidateModel)
    ? candidateModel
    : (availableChoices[0]?.id ?? '');

  const addCandidate = () => {
    if (!selectedModel) return;
    const choice = candidateOptions.find((c) => c.id === selectedModel);
    if (!choice) return;
    const nextCandidates: UiRouteCandidate[] = [
      ...candidates,
      {
        enabled: true,
        target: choice.target,
        provider: choice.provider,
        peerId: choice.peerId,
        model: choice.model,
        qualifiedId: choice.id,
      },
    ];
    setCandidates(nextCandidates);
    const nextAvailable = candidateOptions.find(
      (c) => !nextCandidates.some((cand) => candidateQualifiedId(cand) === c.id),
    );
    setCandidateModel(nextAvailable?.id ?? '');
  };

  const removeCandidate = (idx: number) => {
    setCandidates((prev) => prev.filter((_, i) => i !== idx));
  };

  const moveCandidate = (idx: number, dir: -1 | 1) => {
    const target = idx + dir;
    if (target < 0 || target >= candidates.length) return;
    setCandidates((prev) => {
      const list = [...prev];
      const [moved] = list.splice(idx, 1);
      list.splice(target, 0, moved!);
      return list;
    });
  };

  const handleSubmit = () => {
    const cleanId = routeId.trim();
    if (!cleanId || candidates.length === 0) return;
    if (existingNames.some((n) => n.toLowerCase() === cleanId.toLowerCase())) {
      setFormError(t('vendors.routes.duplicateId', { id: cleanId }));
      return;
    }
    const cleanDisplayName = displayName.trim();
    onSubmit({
      enabled: initialRoute?.enabled ?? true,
      name: cleanId,
      displayName: cleanDisplayName || null,
      strategy,
      candidates,
      breakerState:
        initialRoute && initialRoute.name === cleanId ? initialRoute.breakerState : null,
    });
  };

  return (
    <div className="space-y-3">
      {formError ? <Notice tone="danger">{formError}</Notice> : null}
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_136px]">
        <div>
          <label htmlFor={`${fieldId}-id`} className="mb-1.5 block text-[12px] text-muted-foreground">
            {t('vendors.routes.idLabel')}
          </label>
          <Input
            id={`${fieldId}-id`}
            data-t="route-name"
            aria-label={t('vendors.routes.idLabel')}
            placeholder={t('vendors.routes.idPlaceholder')}
            value={routeId}
            onChange={(e) => {
              setRouteId(e.target.value);
              setFormError(null);
            }}
          />
        </div>
        <div>
          <label
            htmlFor={`${fieldId}-display-name`}
            className="mb-1.5 block text-[12px] text-muted-foreground"
          >
            {t('vendors.routes.displayNameLabel')}
          </label>
          <Input
            id={`${fieldId}-display-name`}
            data-t="route-display-name"
            aria-label={t('vendors.routes.displayNameLabel')}
            placeholder={t('vendors.routes.displayNamePlaceholder')}
            value={displayName}
            onChange={(e) => {
              setDisplayName(e.target.value);
              setFormError(null);
            }}
          />
        </div>
        <div>
          <span className="mb-1.5 block text-[12px] text-muted-foreground">
            {t('vendors.routes.strategyLabel')}
          </span>
          <Pick
            label={t('vendors.routes.strategyLabel')}
            t="route-strategy"
            v={strategy}
            opts={[
              ['failover', t('vendors.routes.strategy.failover')],
              ['round_robin', t('vendors.routes.strategy.roundRobin')],
            ]}
            on={setStrategy}
            w="w-full"
          />
        </div>
      </div>

      <div>
        <span className="mb-1.5 block text-[12px] text-muted-foreground">
          {t('vendors.routes.candidatesLabel')}
        </span>
        {availableChoices.length > 0 ? (
          <div className="flex items-center gap-2">
            <Pick
              label={t('vendors.routes.pickCandidate')}
              t="route-cand-pick"
              v={selectedModel}
              opts={availableChoices.map((c) => [
                c.id,
                t('vendors.routes.candidateOption', { model: c.id, vendor: c.vendorName }),
              ])}
              on={setCandidateModel}
              w="flex-1"
            />
            <Button variant="secondary" data-t="route-cand-add" onClick={addCandidate}>
              {t('vendors.routes.addCandidate')}
            </Button>
          </div>
        ) : (
          <p className="text-[12.5px] text-muted-foreground">
            {candidateOptions.length === 0
              ? t('vendors.routes.noChoices')
              : t('vendors.routes.allChoicesAdded')}
          </p>
        )}
        {candidates.length > 0 ? (
          <ol className="mt-2.5 divide-y rounded-lg border bg-background">
            {candidates.map((cand, i) => {
              const displayId = candidateQualifiedId(cand);
              return (
                <li
                  key={`${displayId}-${i}`}
                  className="flex items-center justify-between gap-2 px-3 py-2 text-[13px]"
                >
                  <span className="flex min-w-0 items-center gap-2 font-mono text-[12.5px]">
                    <span className="min-w-6 shrink-0 font-mono text-[12px] text-muted-foreground tabular-nums">
                      {t('vendors.routes.order', { index: i + 1 })}
                    </span>
                    <BrandLogo
                      hint={candidateVendorHint(cand)}
                      w={15}
                      marks={marks}
                    />
                    <span className="truncate text-foreground">{displayId}</span>
                  </span>
                  <span className="flex shrink-0 items-center gap-0.5">
                    {candidates.length > 1 ? (
                      <>
                        <Button
                          size="icon-sm"
                          variant="ghost"
                          disabled={i === 0}
                          aria-label={t('vendors.routes.moveUp')}
                          className="size-6"
                          onClick={() => moveCandidate(i, -1)}
                        >
                          <ArrowUpIcon className="size-3" />
                        </Button>
                        <Button
                          size="icon-sm"
                          variant="ghost"
                          disabled={i === candidates.length - 1}
                          aria-label={t('vendors.routes.moveDown')}
                          className="size-6"
                          onClick={() => moveCandidate(i, 1)}
                        >
                          <ArrowDownIcon className="size-3" />
                        </Button>
                      </>
                    ) : null}
                    <Button
                      size="sm"
                      variant="ghost"
                      data-t={`route-cand-remove:${displayId}`}
                      className="h-6 px-1.5 text-muted-foreground hover:text-destructive"
                      onClick={() => removeCandidate(i)}
                    >
                      {t('vendors.routes.removeCandidate')}
                    </Button>
                  </span>
                </li>
              );
            })}
          </ol>
        ) : null}
      </div>

      <div className="flex justify-end gap-2">
        <Button size="sm" variant="ghost" data-t="route-cancel" onClick={onCancel}>
          {t('vendors.routes.cancel')}
        </Button>
        <Button
          size="sm"
          data-t="route-save"
          disabled={!routeId.trim() || candidates.length === 0}
          onClick={handleSubmit}
        >
          {mode === 'edit' ? t('vendors.routes.saveChanges') : t('vendors.routes.save')}
        </Button>
      </div>
    </div>
  );
}

function RoutesPanel({
  snapshot,
  onSaveRouter,
  onSetDirectModels,
  onInstallRouter,
  onGoVendors,
}: {
  snapshot: UiSnapshot;
  onSaveRouter: (routes: UiRoute[], defaultRoute: string | null) => void;
  onSetDirectModels: (models: string[], enabled: boolean) => void;
  onInstallRouter: (pluginId: string) => void;
  onGoVendors: () => void;
}) {
  const { t } = useI18n();
  const [adding, setAdding] = useState(false);
  const [editingRouteName, setEditingRouteName] = useState<string | null>(null);
  const [confirmRemoveName, setConfirmRemoveName] = useState<string | null>(null);
  const [copiedModelId, setCopiedModelId] = useState<string | null>(null);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(
    () => () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    },
    [],
  );

  const copyModelId = (id: string) => {
    void navigator.clipboard?.writeText(id);
    setCopiedModelId(id);
    if (copyTimerRef.current !== null) {
      window.clearTimeout(copyTimerRef.current);
    }
    copyTimerRef.current = window.setTimeout(() => {
      setCopiedModelId((curr) => (curr === id ? null : curr));
      copyTimerRef.current = null;
    }, 1800);
  };

  const routes = snapshot.router.routes;
  const scale = entityScale(routes.length);
  const directModels = snapshot.router.directModels;

  const candidateOptions = useMemo<CandidateOption[]>(() => {
    const routeNames = new Set(routes.map((r) => r.name));
    const seen = new Set<string>();
    const out: CandidateOption[] = [];
    for (const dm of directModels) {
      if (seen.has(dm.id)) continue;
      seen.add(dm.id);
      const peerId = dm.isPeer ? (dm.peerId ?? dm.vendorId.replace(/^peer:/, '')) : null;
      const target: 'provider' | 'peer' = dm.isPeer ? 'peer' : 'provider';
      const provider = dm.isPeer ? null : dm.vendorId;
      const model = dm.model ?? stripSinglePrefix(dm.id, dm.isPeer ? (peerId ?? '') : dm.vendorId);
      out.push({
        id: dm.id,
        target,
        provider,
        peerId,
        model,
        vendorId: dm.vendorId,
        vendorName: dm.vendorName,
      });
    }
    for (const c of snapshot.choices) {
      if (routeNames.has(c.id) || seen.has(c.id)) continue;
      seen.add(c.id);
      const isPeer = c.vendorId.startsWith('peer:');
      const peerId = isPeer ? c.vendorId.slice('peer:'.length) : null;
      const target: 'provider' | 'peer' = isPeer ? 'peer' : 'provider';
      const provider = isPeer ? null : c.vendorId;
      const model = stripSinglePrefix(c.id, isPeer ? (peerId ?? '') : c.vendorId);
      out.push({
        id: c.id,
        target,
        provider,
        peerId,
        model,
        vendorId: c.vendorId,
        vendorName: c.vendorName,
      });
    }
    return out;
  }, [directModels, routes, snapshot.choices]);

  const directGroups = useMemo(() => {
    const groups: {
      vendorId: string;
      vendorName: string;
      vendorIcon?: string | null;
      isPeer: boolean;
      models: UiDirectModel[];
    }[] = [];
    const byVendor = new Map<string, (typeof groups)[number]>();
    for (const model of directModels) {
      let group = byVendor.get(model.vendorId);
      if (!group) {
        group = {
          vendorId: model.vendorId,
          vendorName: model.vendorName,
          vendorIcon: model.vendorIcon,
          isPeer: model.isPeer,
          models: [],
        };
        byVendor.set(model.vendorId, group);
        groups.push(group);
      }
      group.models.push(model);
    }
    return groups;
  }, [directModels]);

  const enabledDirectCount = directModels.filter((m) => m.enabled).length;

  const handleCreate = (next: UiRoute) => {
    onSaveRouter([...routes, next], snapshot.router.defaultRoute ?? next.name);
    setAdding(false);
  };

  const handleSaveEdit = (originalName: string, updated: UiRoute) => {
    const next = routes.map((r) => (r.name === originalName ? updated : r));
    const nextDefault =
      snapshot.router.defaultRoute === originalName ? updated.name : snapshot.router.defaultRoute;
    onSaveRouter(next, nextDefault);
    setEditingRouteName(null);
  };

  const toggleRoute = (idx: number, enabled: boolean) => {
    const next = routes.map((r, i) => (i === idx ? { ...r, enabled } : r));
    onSaveRouter(next, snapshot.router.defaultRoute);
  };

  const removeRoute = (idx: number) => {
    const removed = routes[idx];
    const next = routes.filter((_, i) => i !== idx);
    const nextDefault =
      snapshot.router.defaultRoute === removed?.name ? (next[0]?.name ?? null) : snapshot.router.defaultRoute;
    setConfirmRemoveName(null);
    if (removed && editingRouteName === removed.name) {
      setEditingRouteName(null);
    }
    onSaveRouter(next, nextDefault);
  };

  const moveCandidate = (rIdx: number, cIdx: number, dir: -1 | 1) => {
    const target = cIdx + dir;
    const route = routes[rIdx];
    if (!route || target < 0 || target >= route.candidates.length) return;
    const list = [...route.candidates];
    const [moved] = list.splice(cIdx, 1);
    list.splice(target, 0, moved!);
    const next = routes.map((r, i) => (i === rIdx ? { ...r, candidates: list } : r));
    onSaveRouter(next, snapshot.router.defaultRoute);
  };

  return (
    <div className="space-y-3 pt-1">
      {!snapshot.router.active ? (
        <Notice
          tone="muted"
          action={
            snapshot.router.pluginId ? (
              <Button
                size="sm"
                variant="secondary"
                data-t="install-router"
                onClick={() => onInstallRouter(snapshot.router.pluginId!)}
              >
                {t('vendors.routes.installPlugin')}
              </Button>
            ) : undefined
          }
        >
          {t('vendors.routes.pluginRequired')}
        </Notice>
      ) : null}

      <div className="flex flex-wrap items-center justify-between gap-2 pt-3 pb-1">
        <Sub flush>
          {t('vendors.routes.title')}
          {routes.length > 0 ? (
            <span className="ml-1.5 font-normal text-muted-foreground tabular-nums">{routes.length}</span>
          ) : null}
        </Sub>
        <Button
          size="sm"
          variant="secondary"
          data-t="route-new"
          disabled={!snapshot.router.active || candidateOptions.length === 0}
          onClick={() => {
            setEditingRouteName(null);
            setConfirmRemoveName(null);
            setAdding((v) => !v);
          }}
        >
          <PlusIcon className="size-3.5" />
          {t('vendors.routes.new')}
        </Button>
      </div>

      {adding ? (
        <div className="async-reveal rounded-xl border bg-muted/30 p-4">
          <RouteEditor
            mode="create"
            existingNames={routes.map((r) => r.name)}
            candidateOptions={candidateOptions}
            marks={snapshot.marks}
            onCancel={() => setAdding(false)}
            onSubmit={handleCreate}
          />
        </div>
      ) : null}

      {routes.length > 0 ? (
        <div className="divide-y overflow-hidden rounded-xl border">
          {routes.map((route, rIdx) => {
            if (editingRouteName === route.name) {
              return (
                <div key={route.name} className="async-reveal bg-muted/30 p-4">
                  <RouteEditor
                    mode="edit"
                    initialRoute={route}
                    existingNames={routes.filter((r) => r.name !== route.name).map((r) => r.name)}
                    candidateOptions={candidateOptions}
                    marks={snapshot.marks}
                    onCancel={() => setEditingRouteName(null)}
                    onSubmit={(updated) => handleSaveEdit(route.name, updated)}
                  />
                </div>
              );
            }

            const uniqueHints = Array.from(
              new Set(route.candidates.map((c) => candidateVendorHint(c))),
            ).slice(0, 3);
            const displayName = route.displayName?.trim() || '';
            const hasCustomName = displayName.length > 0 && displayName !== route.name;

            return (
              <div key={route.name} className="px-4">
                <div className={`flex items-center justify-between gap-3 py-2 ${scale.row}`}>
                  <div className="flex min-w-0 items-center gap-3">
                    <span className="flex shrink-0 -space-x-1.5">
                      {uniqueHints.length > 0 ? (
                        uniqueHints.map((hint) => (
                          <span
                            key={hint}
                            className="grid place-items-center rounded-full border bg-background"
                            style={{ width: scale.box, height: scale.box }}
                          >
                            <BrandLogo hint={hint} w={scale.dense ? 15 : 18} marks={snapshot.marks} />
                          </span>
                        ))
                      ) : (
                        <span
                          className="grid place-items-center rounded-full border bg-muted/50 text-muted-foreground"
                          style={{ width: scale.box, height: scale.box }}
                        >
                          <GitBranchIcon className="size-3.5" />
                        </span>
                      )}
                    </span>
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        {hasCustomName ? (
                          <>
                            <span
                              className={`truncate font-semibold ${scale.title}`}
                              title={displayName}
                            >
                              {displayName}
                            </span>
                            <span className="rounded-sm border px-1.5 py-0.5 font-mono text-[12px] text-muted-foreground">
                              {route.name}
                            </span>
                          </>
                        ) : (
                          <span
                            className={`truncate font-mono font-semibold ${scale.title}`}
                            title={route.name}
                          >
                            {route.name}
                          </span>
                        )}
                        <span className="rounded-sm bg-secondary px-1.5 py-0.5 text-[12px] text-muted-foreground">
                          {route.strategy === 'round_robin'
                            ? t('vendors.routes.strategy.roundRobin')
                            : t('vendors.routes.strategy.failover')}
                        </span>
                        {route.breakerState && route.breakerState !== 'closed' ? (
                          <span className="rounded-sm bg-warning-soft px-1.5 py-0.5 text-[12px] text-warning">
                            {t('vendors.routes.breakerOpen')}
                          </span>
                        ) : null}
                      </div>
                      <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[12px] text-muted-foreground">
                        {route.candidates.map((cand, cIdx) => {
                          const displayId = candidateQualifiedId(cand);
                          return (
                            <span key={`${displayId}-${cIdx}`} className="inline-flex items-center gap-1">
                              {cIdx > 0 ? <ArrowRightIcon className="size-3 opacity-60" /> : null}
                              <span className="font-mono text-[12px] text-foreground/85">{displayId}</span>
                            </span>
                          );
                        })}
                      </div>
                    </div>
                  </div>
                  <div className="flex shrink-0 items-center gap-1.5">
                    {confirmRemoveName === route.name ? (
                      <div className="flex items-center gap-1.5">
                        <Button
                          size="sm"
                          variant="destructive"
                          data-t={`route-confirm-remove:${route.name}`}
                          onClick={() => removeRoute(rIdx)}
                        >
                          {t('vendors.routes.confirmDelete')}
                        </Button>
                        <Button size="sm" variant="ghost" onClick={() => setConfirmRemoveName(null)}>
                          {t('vendors.routes.cancel')}
                        </Button>
                      </div>
                    ) : (
                      <>
                        <Switch
                          checked={route.enabled}
                          aria-label={route.name}
                          onCheckedChange={(on) => toggleRoute(rIdx, on)}
                        />
                        <Button
                          size="icon-sm"
                          variant="ghost"
                          data-t={`route-edit:${route.name}`}
                          aria-label={t('vendors.routes.editAria', { name: route.name })}
                          title={t('vendors.routes.edit')}
                          className="text-muted-foreground hover:text-foreground"
                          onClick={() => {
                            setAdding(false);
                            setConfirmRemoveName(null);
                            setEditingRouteName(route.name);
                          }}
                        >
                          <PencilIcon className="size-3.5" />
                        </Button>
                        <Button
                          size="icon-sm"
                          variant="ghost"
                          aria-label={t('vendors.routes.deleteAria', { name: route.name })}
                          title={t('vendors.routes.delete')}
                          className="text-muted-foreground hover:text-destructive"
                          onClick={() => {
                            setAdding(false);
                            setEditingRouteName(null);
                            setConfirmRemoveName(route.name);
                          }}
                        >
                          <Trash2Icon className="size-3.5" />
                        </Button>
                      </>
                    )}
                  </div>
                </div>

                {route.candidates.length > 1 ? (
                  <ol className="space-y-1 border-t pt-2 pb-3">
                    {route.candidates.map((cand, cIdx) => {
                      const displayId = candidateQualifiedId(cand);
                      return (
                        <li
                          key={`${displayId}-${cIdx}`}
                          className="flex items-center justify-between gap-2 text-[12.5px]"
                        >
                          <span className="flex min-w-0 items-center gap-2 font-mono text-[12px] text-muted-foreground">
                            <span className="min-w-6 shrink-0 font-mono text-[12px] text-foreground tabular-nums">
                              {t('vendors.routes.order', { index: cIdx + 1 })}
                            </span>
                            <BrandLogo
                              hint={candidateVendorHint(cand)}
                              w={14}
                              marks={snapshot.marks}
                            />
                            <span className="truncate">{displayId}</span>
                          </span>
                          <span className="flex shrink-0 items-center gap-0.5">
                            <Button
                              size="icon-sm"
                              variant="ghost"
                              disabled={cIdx === 0}
                              aria-label={t('vendors.routes.moveUp')}
                              className="size-6"
                              onClick={() => moveCandidate(rIdx, cIdx, -1)}
                            >
                              <ArrowUpIcon className="size-3" />
                            </Button>
                            <Button
                              size="icon-sm"
                              variant="ghost"
                              disabled={cIdx === route.candidates.length - 1}
                              aria-label={t('vendors.routes.moveDown')}
                              className="size-6"
                              onClick={() => moveCandidate(rIdx, cIdx, 1)}
                            >
                              <ArrowDownIcon className="size-3" />
                            </Button>
                          </span>
                        </li>
                      );
                    })}
                  </ol>
                ) : null}
              </div>
            );
          })}
        </div>
      ) : !adding ? (
        <div className="rounded-xl border border-dashed px-5 py-8 text-center">
          <p className="text-[13.5px] font-medium text-foreground">{t('vendors.routes.emptyTitle')}</p>
          <p className="mt-1 text-[12.5px] text-muted-foreground">
            {candidateOptions.length === 0
              ? t('vendors.routes.emptyNoProviders')
              : t('vendors.routes.emptyHint')}
          </p>
          <div className="mt-3 flex justify-center">
            {candidateOptions.length === 0 ? (
              <Button size="sm" variant="secondary" onClick={onGoVendors}>
                {t('vendors.routes.goProviders')}
              </Button>
            ) : !snapshot.router.active ? (
              snapshot.router.pluginId ? (
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={() => onInstallRouter(snapshot.router.pluginId!)}
                >
                  {t('vendors.routes.installPlugin')}
                </Button>
              ) : null
            ) : (
              <Button
                size="sm"
                variant="secondary"
                onClick={() => {
                  setEditingRouteName(null);
                  setConfirmRemoveName(null);
                  setAdding(true);
                }}
              >
                <PlusIcon className="size-3.5" />
                {t('vendors.routes.new')}
              </Button>
            )}
          </div>
        </div>
      ) : null}

      <section className="space-y-2.5 pt-4" data-t="direct-models-section">
        <div className="flex flex-wrap items-center justify-between gap-2 pb-1">
          <Sub flush>
            {t('vendors.routes.directTitle')}
            {directModels.length > 0 ? (
              <span className="ml-1.5 font-normal text-muted-foreground tabular-nums">
                {enabledDirectCount} / {directModels.length}
              </span>
            ) : null}
          </Sub>
        </div>

        {directGroups.length > 0 ? (
          <div className="divide-y overflow-hidden rounded-xl border">
            {directGroups.map((group) => {
              const groupEnabled = group.models.filter((m) => m.enabled).length;
              const allGroupEnabled = groupEnabled === group.models.length;
              return (
                <div key={group.vendorId}>
                  <div className="flex items-center justify-between gap-3 bg-muted/30 px-4 py-2">
                    <div className="flex min-w-0 items-center gap-2">
                      {group.isPeer ? (
                        <ServerIcon className="size-4 shrink-0 text-muted-foreground" />
                      ) : (
                        <BrandLogo
                          hint={group.vendorName}
                          icon={group.vendorIcon}
                          w={16}
                          marks={snapshot.marks}
                        />
                      )}
                      <span className="truncate text-[13px] font-medium text-foreground">
                        {group.vendorName}
                      </span>
                      {group.isPeer ? (
                        <span className="rounded-sm border bg-background px-1.5 py-0.5 text-[12px] text-muted-foreground">
                          {t('vendors.routes.directPeerBadge')}
                        </span>
                      ) : null}
                      <span className="text-[12px] text-muted-foreground tabular-nums">
                        {groupEnabled} / {group.models.length}
                      </span>
                    </div>
                    {group.models.length > 1 ? (
                      <Switch
                        checked={allGroupEnabled}
                        data-t={`direct-group-toggle:${group.vendorId}`}
                        aria-label={t('vendors.routes.directToggleGroupAria', {
                          vendor: group.vendorName,
                        })}
                        onCheckedChange={(on) =>
                          onSetDirectModels(
                            group.models.map((m) => m.id),
                            on,
                          )
                        }
                      />
                    ) : null}
                  </div>
                  <ul className="divide-y border-t">
                    {group.models.map((model) => {
                      const hasDistinctName = model.name.trim() !== '' && model.name !== model.id;
                      return (
                        <li
                          key={model.id}
                          className="flex items-center justify-between min-h-11 gap-3 px-4 py-1 transition-colors hover:bg-accent/35"
                        >
                          <div
                            className={`flex min-w-0 items-center gap-2.5 ${model.enabled ? '' : 'opacity-60'}`}
                          >
                            <BrandLogo
                              hint={
                                model.isPeer
                                  ? (model.model ??
                                    stripSinglePrefix(
                                      model.id,
                                      model.peerId ?? model.vendorId.replace(/^peer:/, ''),
                                    ))
                                  : model.vendorId
                              }
                              w={15}
                              marks={snapshot.marks}
                            />
                            <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5">
                              {hasDistinctName ? (
                                <span
                                  className="truncate text-[13.5px] font-medium text-foreground"
                                  title={model.name}
                                >
                                  {model.name}
                                </span>
                              ) : null}
                              <span className="inline-flex min-w-0 max-w-full items-center gap-1">
                                <span
                                  className={
                                    hasDistinctName
                                      ? 'truncate font-mono text-[12px] text-muted-foreground'
                                      : 'truncate font-mono text-[13px] font-medium text-foreground'
                                  }
                                  title={model.id}
                                >
                                  {model.id}
                                </span>
                                <button
                                  type="button"
                                  data-t={`direct-model-copy:${model.id}`}
                                  aria-label={
                                    copiedModelId === model.id
                                      ? t('vendors.routes.directCopiedAria', { model: model.id })
                                      : t('vendors.routes.directCopyAria', { model: model.id })
                                  }
                                  title={
                                    copiedModelId === model.id
                                      ? t('vendors.routes.directCopied')
                                      : t('vendors.routes.directCopy')
                                  }
                                  className="inline-flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                                  onClick={() => copyModelId(model.id)}
                                >
                                  {copiedModelId === model.id ? (
                                    <CheckIcon className="size-3 text-success" />
                                  ) : (
                                    <CopyIcon className="size-3" />
                                  )}
                                </button>
                              </span>
                            </div>
                          </div>
                          <Switch
                            checked={model.enabled}
                            data-t={`direct-model-toggle:${model.id}`}
                            aria-label={t('vendors.routes.directToggleModelAria', {
                              model: model.id,
                            })}
                            onCheckedChange={(on) => onSetDirectModels([model.id], on)}
                          />
                        </li>
                      );
                    })}
                  </ul>
                </div>
              );
            })}
          </div>
        ) : (
          <div className="rounded-xl border border-dashed px-4 py-5 text-center text-[13px] text-muted-foreground">
            {t('vendors.routes.directEmpty')}
          </div>
        )}
      </section>
    </div>
  );
}

export function VendorsPage({
  snapshot,
  view,
  onView,
  drawer,
  onOpenDrawer,
  onOfferModels,
  onSaveRouter,
  onSetDirectModels,
  onInstallRouter,
}: {
  snapshot: UiSnapshot;
  view: VendorView;
  onView: (next: VendorView) => void;
  drawer: DrawerState;
  onOpenDrawer: (next: DrawerState) => void;
  onOfferModels: (plugin: string, id: string, models: string[], on: boolean) => void;
  onSaveRouter: (routes: UiRoute[], defaultRoute: string | null) => void;
  onSetDirectModels: (models: string[], enabled: boolean) => void;
  onInstallRouter: (pluginId: string) => void;
}) {
  const { t, plural } = useI18n();
  const adding = drawer?.kind === 'new-vendor';
  const { dense, box } = entityScale(snapshot.vendors.length);

  return (
    <div>
      <div className="pt-3 pb-1">
        <Seg
          label={t('vendors.tabs.label')}
          t="prov-sec"
          v={view}
          opts={[
            ['vendors', t('vendors.tabs.vendors')],
            ['routes', t('vendors.tabs.routes')],
          ]}
          on={(v) => onView(v === 'routes' ? 'routes' : 'vendors')}
        />
      </div>

      {view === 'routes' ? (
        <RoutesPanel
          snapshot={snapshot}
          onSaveRouter={onSaveRouter}
          onSetDirectModels={onSetDirectModels}
          onInstallRouter={onInstallRouter}
          onGoVendors={() => onView('vendors')}
        />
      ) : (
        <>
          {snapshot.vendors.map((row) => {
            const active =
              drawer?.kind === 'vendor' && drawer.plugin === row.plugin && drawer.id === row.id;
            const st = vendorState(row, t, plural);

            return (
              <Unit
                key={`${row.plugin}:${row.id}`}
                active={active}
                dense={dense}
                t={`pconf:${row.id}`}
                pic={<BrandLogo hint={row.name} icon={row.icon} w={box} marks={snapshot.marks} />}
                name={row.name}
                sub={
                  <>
                    {[row.plan, st.bad ? '' : st.text].filter(Boolean).join(' · ')}
                    {st.bad && row.models.length > 0 ? (
                      <span className="text-destructive">
                        {row.plan ? ' · ' : ''}
                        {st.text}
                      </span>
                    ) : null}
                  </>
                }
                picker={
                  // Without models the reason stands where they would.
                  st.bad && row.models.length === 0 ? (
                    <span className="line-clamp-2 text-[13px] text-destructive">{st.text}</span>
                  ) : (
                    <OfferModelsPicker
                      vendor={row}
                      marks={snapshot.marks}
                      onChange={(models, on) => onOfferModels(row.plugin, row.id, models, on)}
                    />
                  )
                }
                quota={<QuotaBar quota={row.quota} />}
                extra={
                  <Faces
                    w={16}
                    max={3}
                    agents={snapshot.agents.filter((a) => row.usedByAgentIds.includes(a.canonicalId))}
                  />
                }
                conf
                onOpen={() =>
                  onOpenDrawer(active ? null : { kind: 'vendor', plugin: row.plugin, id: row.id })
                }
              />
            );
          })}

          <AddRow
            t="addprov"
            active={adding}
            onClick={() => onOpenDrawer(adding ? null : { kind: 'new-vendor' })}
          >
            {t('vendors.add')}
          </AddRow>
        </>
      )}
    </div>
  );
}
