import { useState } from 'react';
import {
  ArrowDownIcon,
  ArrowRightIcon,
  ArrowUpIcon,
  GitBranchIcon,
  PlusIcon,
  Trash2Icon,
} from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Input } from '@/components/panelui/input';
import { Switch } from '@/components/panelui/switch';
import { BrandLogo } from '../art';
import { AddRow, Notice, OfferModelsPicker, Pick, QuotaBar, Seg, Sub, Unit } from '../components/shared';
import { Faces } from '../components/tools';
import { useI18n, type PluralFn, type TranslateFn } from '../i18n';
import type { DrawerState, UiRoute, UiSnapshot, UiVendorRow } from '../types';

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

function candidateVendorHint(model: string, provider: string | null): string {
  if (provider) return provider;
  return model.includes('/') ? model.split('/')[0]! : model;
}

function RoutesPanel({
  snapshot,
  onSaveRouter,
  onInstallRouter,
  onGoVendors,
}: {
  snapshot: UiSnapshot;
  onSaveRouter: (routes: UiRoute[], defaultRoute: string | null) => void;
  onInstallRouter: (pluginId: string) => void;
  onGoVendors: () => void;
}) {
  const { t } = useI18n();
  const [adding, setAdding] = useState(false);
  const [name, setName] = useState('');
  const [strategy, setStrategy] = useState('failover');
  const [picked, setPicked] = useState<string[]>([]);
  const [candidateModel, setCandidateModel] = useState(snapshot.choices[0]?.id ?? '');

  const routes = snapshot.router.routes;
  const [confirmRemoveIdx, setConfirmRemoveIdx] = useState<number | null>(null);
  const [formError, setFormError] = useState<string | null>(null);

  const addCandidate = () => {
    const id = candidateModel || snapshot.choices[0]?.id;
    if (!id || picked.includes(id)) return;
    setPicked([...picked, id]);
  };

  const handleCreate = () => {
    const clean = name.trim();
    if (!clean || picked.length === 0) return;
    if (routes.some((r) => r.name.toLowerCase() === clean.toLowerCase())) {
      setFormError(t('vendors.routes.duplicateName', { name: clean }));
      return;
    }
    const next: UiRoute = {
      enabled: true,
      name: clean,
      displayName: clean,
      strategy,
      candidates: picked.map((m) => {
        const choice = snapshot.choices.find((c) => c.id === m);
        return { enabled: true, provider: choice?.vendorId ?? null, model: m };
      }),
      breakerState: null,
    };
    onSaveRouter([...routes, next], snapshot.router.defaultRoute ?? clean);
    setName('');
    setPicked([]);
    setFormError(null);
    setAdding(false);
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
    setConfirmRemoveIdx(null);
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
          disabled={!snapshot.router.active || snapshot.choices.length === 0}
          onClick={() => {
            setFormError(null);
            setAdding((v) => !v);
          }}
        >
          <PlusIcon className="size-3.5" />
          {t('vendors.routes.new')}
        </Button>
      </div>

      {adding ? (
        <div className="async-reveal space-y-3 rounded-xl border bg-muted/30 p-4">
          {formError ? <Notice tone="danger">{formError}</Notice> : null}
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div>
              <label htmlFor="route-name-input" className="mb-1.5 block text-[12px] text-muted-foreground">
                {t('vendors.routes.nameLabel')}
              </label>
              <Input
                id="route-name-input"
                data-t="route-name"
                aria-label={t('vendors.routes.nameLabel')}
                placeholder={t('vendors.routes.namePlaceholder')}
                value={name}
                onChange={(e) => {
                  setName(e.target.value);
                  setFormError(null);
                }}
              />
            </div>
            <div>
              <span className="mb-1.5 block text-[12px] text-muted-foreground">{t('vendors.routes.strategyLabel')}</span>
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
            <span className="mb-1.5 block text-[12px] text-muted-foreground">{t('vendors.routes.candidatesLabel')}</span>
            <div className="flex items-center gap-2">
              <Pick
                label={t('vendors.routes.pickCandidate')}
                t="route-cand-pick"
                v={candidateModel || snapshot.choices[0]?.id || ''}
                opts={snapshot.choices.map((c) => [
                  c.id,
                  t('vendors.routes.candidateOption', { model: c.name, vendor: c.vendorName }),
                ])}
                on={setCandidateModel}
                w="flex-1"
              />
              <Button variant="secondary" data-t="route-cand-add" onClick={addCandidate}>
                {t('vendors.routes.addCandidate')}
              </Button>
            </div>
            {picked.length > 0 ? (
              <ol className="mt-2.5 divide-y rounded-lg border bg-background">
                {picked.map((id, i) => (
                  <li key={id} className="flex items-center justify-between gap-2 px-3 py-2 text-[13px]">
                    <span className="flex min-w-0 items-center gap-2 font-mono text-[12.5px]">
                      <BrandLogo hint={id} w={15} marks={snapshot.marks} />
                      <span className="shrink-0 font-sans text-[12px] text-muted-foreground">
                        {i === 0 ? t('vendors.routes.primary') : t('vendors.routes.backup', { index: i })}
                      </span>
                      <span className="truncate text-foreground">{id}</span>
                    </span>
                    <Button
                      size="sm"
                      variant="ghost"
                      className="h-6 px-1.5 text-muted-foreground"
                      onClick={() => setPicked(picked.filter((x) => x !== id))}
                    >
                      {t('vendors.routes.removeCandidate')}
                    </Button>
                  </li>
                ))}
              </ol>
            ) : null}
          </div>

          <div className="flex justify-end gap-2">
            <Button size="sm" variant="ghost" onClick={() => setAdding(false)}>
              {t('vendors.routes.cancel')}
            </Button>
            <Button
              size="sm"
              data-t="route-save"
              disabled={!name.trim() || picked.length === 0}
              onClick={handleCreate}
            >
              {t('vendors.routes.save')}
            </Button>
          </div>
        </div>
      ) : null}

      {routes.length > 0 ? (
        <div className="divide-y rounded-xl border">
          {routes.map((route, rIdx) => {
            const uniqueHints = Array.from(
              new Set(route.candidates.map((c) => candidateVendorHint(c.model, c.provider))),
            ).slice(0, 3);
            return (
              <div key={route.name} className="space-y-2.5 px-4 py-3.5">
                <div className="flex items-center justify-between gap-3">
                  <div className="flex min-w-0 items-center gap-3">
                    <span className="flex shrink-0 -space-x-1.5">
                      {uniqueHints.length > 0 ? (
                        uniqueHints.map((hint) => (
                          <span
                            key={hint}
                            className="grid size-7 place-items-center rounded-full border bg-background"
                          >
                            <BrandLogo hint={hint} w={15} marks={snapshot.marks} />
                          </span>
                        ))
                      ) : (
                        <span className="grid size-7 place-items-center rounded-full border bg-muted/50 text-muted-foreground">
                          <GitBranchIcon className="size-3.5" />
                        </span>
                      )}
                    </span>
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <span
                          className="truncate text-[14.5px] font-semibold"
                          title={route.displayName || route.name}
                        >
                          {route.displayName || route.name}
                        </span>
                        <span className="rounded-sm border px-1.5 py-0.5 font-mono text-[12px] text-muted-foreground">
                          {route.name}
                        </span>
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
                        {route.candidates.map((cand, cIdx) => (
                          <span key={`${cand.model}-${cIdx}`} className="inline-flex items-center gap-1">
                            {cIdx > 0 ? <ArrowRightIcon className="size-3 opacity-60" /> : null}
                            <span className="font-mono text-[12px] text-foreground/85">{cand.model}</span>
                          </span>
                        ))}
                      </div>
                    </div>
                  </div>
                  <div className="flex shrink-0 items-center gap-2">
                    <Switch
                      checked={route.enabled}
                      aria-label={route.name}
                      onCheckedChange={(on) => toggleRoute(rIdx, on)}
                    />
                    {confirmRemoveIdx === rIdx ? (
                      <div className="flex items-center gap-1.5">
                        <Button
                          size="sm"
                          variant="destructive"
                          data-t={`route-confirm-remove:${route.name}`}
                          onClick={() => removeRoute(rIdx)}
                        >
                          {t('vendors.routes.confirmDelete')}
                        </Button>
                        <Button size="sm" variant="ghost" onClick={() => setConfirmRemoveIdx(null)}>
                          {t('vendors.routes.cancel')}
                        </Button>
                      </div>
                    ) : (
                      <Button
                        size="icon-sm"
                        variant="ghost"
                        aria-label={t('vendors.routes.deleteAria', { name: route.name })}
                        className="text-muted-foreground hover:text-destructive"
                        onClick={() => setConfirmRemoveIdx(rIdx)}
                      >
                        <Trash2Icon className="size-3.5" />
                      </Button>
                    )}
                  </div>
                </div>

                {route.candidates.length > 1 ? (
                  <ol className="space-y-1 border-t pt-2">
                    {route.candidates.map((cand, cIdx) => (
                      <li
                        key={`${cand.model}-${cIdx}`}
                        className="flex items-center justify-between gap-2 text-[12.5px]"
                      >
                        <span className="flex min-w-0 items-center gap-2 font-mono text-[12px] text-muted-foreground">
                          <span className="min-w-16 shrink-0 font-sans text-[12px] text-foreground">
                            {cIdx === 0 ? t('vendors.routes.primary') : t('vendors.routes.backup', { index: cIdx })}
                          </span>
                          <BrandLogo
                            hint={candidateVendorHint(cand.model, cand.provider)}
                            w={14}
                            marks={snapshot.marks}
                          />
                          <span className="truncate">{cand.model}</span>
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
                    ))}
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
            {snapshot.choices.length === 0
              ? t('vendors.routes.emptyNoProviders')
              : t('vendors.routes.emptyHint')}
          </p>
          <div className="mt-3 flex justify-center">
            {snapshot.choices.length === 0 ? (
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
              <Button size="sm" variant="secondary" onClick={() => setAdding(true)}>
                <PlusIcon className="size-3.5" />
                {t('vendors.routes.new')}
              </Button>
            )}
          </div>
        </div>
      ) : null}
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
  onInstallRouter,
}: {
  snapshot: UiSnapshot;
  view: VendorView;
  onView: (next: VendorView) => void;
  drawer: DrawerState;
  onOpenDrawer: (next: DrawerState) => void;
  onOfferModels: (plugin: string, id: string, models: string[], on: boolean) => void;
  onSaveRouter: (routes: UiRoute[], defaultRoute: string | null) => void;
  onInstallRouter: (pluginId: string) => void;
}) {
  const { t, plural } = useI18n();
  const adding = drawer?.kind === 'new-vendor';
  const dense = snapshot.vendors.length >= 5;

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
                pic={<BrandLogo hint={row.name} icon={row.icon} w={dense ? 30 : 38} marks={snapshot.marks} />}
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
