import { useId, useMemo, useState, type ReactNode } from 'react';
import {
  ChevronRightIcon,
  CircleAlertIcon,
  CircleCheckIcon,
  GitBranchIcon,
  InfoIcon,
  PlusIcon,
  TriangleAlertIcon,
} from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { ModelPicker, type ModelPickerItem, type ModelPickerProvider } from '@/components/panelui/model-picker';
import { Select } from '@/components/panelui/select';
import { Tabs } from '@/components/panelui/tabs';
import { BrandLogo } from '../art';
import { formatReset } from '../format';
import { useI18n } from '../i18n';
import { DENSE_FROM, entityScale } from '../row-scale';
import type { UiAgent, UiQuota, UiSnapshot, UiVendorRow } from '../types';

const NOTICE = {
  muted: { box: 'border border-border bg-muted/40 text-foreground', sign: 'text-muted-foreground', icon: <InfoIcon /> },
  ok: { box: 'bg-success-soft', sign: 'text-success', icon: <CircleCheckIcon /> },
  warn: { box: 'bg-warning-soft', sign: 'text-warning', icon: <TriangleAlertIcon /> },
  danger: { box: 'bg-destructive-soft', sign: 'text-destructive', icon: <CircleAlertIcon /> },
};

/**
 * Contextual inline notice following the 4-tier signal hierarchy:
 * muted (missing optional capability + CTA), warn (risk/boundary), danger (active error), ok (guarantee).
 */
export function Notice({
  tone,
  icon,
  title,
  action,
  children,
}: {
  tone: keyof typeof NOTICE;
  icon?: ReactNode;
  title?: string;
  action?: ReactNode;
  children: ReactNode;
}) {
  const { box, sign, icon: usual } = NOTICE[tone];
  return (
    <div
      role={tone === 'danger' ? 'alert' : undefined}
      data-notice={tone}
      title={title}
      className={`my-2 flex items-center gap-2.5 rounded-lg px-3 py-2.5 text-[13px] leading-5 ${box}`}
    >
      <span className={`shrink-0 [&_svg]:size-4 ${sign}`}>{icon ?? usual}</span>
      <span className="selectable min-w-0 flex-1 break-words">{children}</span>
      {action ? <span className="shrink-0">{action}</span> : null}
    </div>
  );
}

export function Pick({
  v,
  opts,
  on,
  t,
  label,
  w,
  size = 'md',
}: {
  v: string;
  opts: [string, string][];
  on: (v: string) => void;
  t?: string;
  label: string;
  w?: string;
  size?: 'sm' | 'md';
}) {
  return (
    <Select
      value={v}
      onValueChange={(x) => on(String(x))}
      items={opts.map(([value, l]) => ({ value, label: l }))}
    >
      <Select.Trigger variant="default" size={size} data-t={t} aria-label={label} className={w}>
        <Select.Value />
      </Select.Trigger>
      <Select.Content>
        {opts.map(([k, l]) => (
          <Select.Item key={k} value={k}>
            {l}
          </Select.Item>
        ))}
      </Select.Content>
    </Select>
  );
}

export function Seg({
  v,
  opts,
  on,
  t,
  label,
  disabled,
}: {
  v: string;
  opts: [string, ReactNode][];
  on: (v: string) => void;
  t?: string;
  label: string;
  disabled?: boolean;
}) {
  return (
    <Tabs variant="segmented" value={v} onValueChange={(x) => on(String(x))}>
      <Tabs.List aria-label={label} data-t={t}>
        {opts.map(([k, l]) => (
          <Tabs.Trigger key={k} value={k} disabled={disabled} data-t={t ? `${t}:${k}` : undefined}>
            {l}
          </Tabs.Trigger>
        ))}
      </Tabs.List>
    </Tabs>
  );
}

/** A shade under the percentage beside it; on dark that shade needs more ink to stay readable. */
export function ResetTime({ at, className = '' }: { at?: string | null; className?: string }) {
  const { t, locale } = useI18n();
  const reset = formatReset(at, t, locale);
  if (!reset) return null;
  return (
    <span
      data-t="quota-reset"
      title={reset.left}
      className={`text-[12px] font-normal text-muted-foreground/75 tabular-nums dark:text-muted-foreground/90 ${className}`}
      onPointerEnter={(e) => {
        e.currentTarget.title = formatReset(at, t, locale)?.left ?? '';
      }}
    >
      {reset.text}
    </span>
  );
}

export function QuotaBar({ quota }: { quota?: UiQuota | null }) {
  if (!quota) return null;
  const pct = quota.remaining ?? (quota.used !== null ? Math.max(0, 100 - quota.used) : null);
  const low = pct !== null && pct < 20;
  return (
    <div className={`tabular-nums ${low ? 'font-medium text-destructive' : 'text-muted-foreground'}`}>
      {pct !== null ? (
        <span
          role="progressbar"
          aria-valuenow={Math.round(pct)}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-label={quota.text}
          className="relative mb-1.5 block h-1.5 w-full max-w-[164px] overflow-hidden rounded-[2px]"
        >
          <i className="absolute inset-0 bg-foreground/12" />
          <i
            className={`quota-fill relative block h-full ${low ? 'bg-destructive' : 'bg-foreground'}`}
            style={{ width: `${Math.min(100, Math.max(0, pct))}%` }}
          />
        </span>
      ) : null}
      <span className="block truncate text-[13px]" title={quota.text}>
        {quota.text}
      </span>
      {pct !== null ? <ResetTime at={quota.resetsAt} className="block truncate" /> : null}
    </div>
  );
}

export function Unit({
  pic,
  name,
  sub,
  picker,
  quota,
  extra,
  conf,
  action,
  sw,
  active,
  dense,
  onOpen,
  t,
  ripple,
  booting = false,
  arrived = false,
}: {
  pic: ReactNode;
  name: string;
  sub?: ReactNode;
  picker?: ReactNode;
  quota?: ReactNode;
  extra?: ReactNode;
  conf?: boolean;
  /** Takes the place of the configure button and the switch. */
  action?: ReactNode;
  sw?: ReactNode;
  active?: boolean;
  /** One of many: `entityScale` says from when on. */
  dense?: boolean;
  onOpen?: () => void;
  t?: string;
  /** Optional Bayer dither ripple layer behind row content. */
  ripple?: ReactNode;
  /** True right after an off->on switch so details ride the ripple into place. */
  booting?: boolean;
  /** True briefly right after a newly installed agent joins the list. */
  arrived?: boolean;
}) {
  const { t: tr } = useI18n();
  const scale = entityScale(dense ? DENSE_FROM : 0);
  return (
    <div
      data-drawer-row={conf ? '' : undefined}
      data-booting={booting ? 'true' : undefined}
      data-arrived={arrived ? 'true' : undefined}
      className={`unit relative -mx-3 overflow-hidden border-b px-3 transition-colors ${scale.row} ${
        active ? 'bg-accent' : 'hover:bg-accent/45'
      }`}
    >
      {ripple}
      <span className="relative z-1 grid w-[56px] place-items-center">{pic}</span>
      <button
        type="button"
        data-drawer-open=""
        disabled={!conf}
        aria-label={tr('comp.unit.configureAria', { name })}
        className="relative z-1 flex h-full min-w-0 flex-col justify-center rounded-lg text-left disabled:cursor-default"
        onClick={onOpen}
      >
        <span className={`block truncate font-semibold tracking-[-0.01em] ${scale.title}`}>{name}</span>
        {sub ? <span className="block truncate text-[13px] text-muted-foreground">{sub}</span> : null}
      </button>
      <div className="unit-slot relative z-1 min-w-0" data-slot="0">{picker}</div>
      <div className="unit-slot relative z-1 min-w-0" data-slot="1">{quota}</div>
      <div className="unit-extra unit-slot relative z-1 min-w-0" data-slot="2">{extra}</div>
      {action ? (
        <div className="relative z-1 col-span-2 justify-self-end">{action}</div>
      ) : (
        <>
          <div className="relative z-1">
            {conf ? (
              <Button variant="secondary" size="sm" data-t={t} aria-expanded={active} className="gap-1 px-2.5" onClick={onOpen}>
                {tr('comp.unit.configure')}
                <ChevronRightIcon className="size-3.5 opacity-60" />
              </Button>
            ) : null}
          </div>
          <div className="relative z-1 flex justify-self-end">{sw}</div>
        </>
      )}
    </div>
  );
}

export function AddRow({
  t,
  active,
  onClick,
  children,
}: {
  t?: string;
  active?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      data-t={t}
      className={`unit -mx-3 min-h-[60px] w-[calc(100%+1.5rem)] rounded-xl px-3 text-left transition-colors ${
        active
          ? 'bg-accent text-foreground'
          : 'text-muted-foreground hover:bg-accent hover:text-foreground'
      }`}
      onClick={onClick}
    >
      <span className="grid w-[56px] place-items-center">
        <PlusIcon className="size-5" />
      </span>
      <span className="col-start-2 -col-end-1 text-[14px] font-medium">{children}</span>
    </button>
  );
}

export function Line({ n, tall, children }: { n: string; tall?: boolean; children: ReactNode }) {
  return (
    <div
      className={`grid min-h-[52px] grid-cols-[88px_minmax(0,1fr)] gap-3 border-b py-2 last:border-b-0 ${tall ? 'items-start [&>span]:pt-0.5' : 'items-center'}`}
    >
      <span className="font-medium">{n}</span>
      <div className="flex min-w-0 flex-wrap items-center gap-2">{children}</div>
    </div>
  );
}

export function Sub({ flush, children }: { flush?: boolean; children: ReactNode }) {
  return (
    <h3
      className={`text-[13px] font-semibold text-muted-foreground ${
        flush ? '' : 'pt-6 pb-1 first:pt-2'
      }`}
    >
      {children}
    </h3>
  );
}

/** Two or three figures at a glance, on a soft ground without a border. */
export function Facts({ items }: { items: { label: string; value: ReactNode; tone?: 'warn' | 'danger' }[] }) {
  return (
    <dl
      data-t="facts"
      className="my-3 grid gap-x-4 gap-y-3 rounded-xl bg-secondary/40 px-4 py-3"
      style={{ gridTemplateColumns: `repeat(${Math.min(3, items.length)}, minmax(0, 1fr))` }}
    >
      {items.map(({ label, value, tone }) => (
        <div key={label} className="min-w-0">
          <dt className="truncate text-[12px] text-muted-foreground">{label}</dt>
          <dd
            className={`mt-0.5 min-w-0 truncate font-medium tabular-nums ${
              tone === 'danger' ? 'text-destructive' : tone === 'warn' ? 'text-warning' : ''
            }`}
            title={typeof value === 'string' ? value : undefined}
          >
            {value}
          </dd>
        </div>
      ))}
    </dl>
  );
}

/**
 * Settings that are seldom touched, behind one row that says how they stand.
 * What is inside comes in on the first opening and stays, so a draft survives folding. Errors and warnings never go in here.
 */
export function Fold({
  title,
  summary,
  tone,
  t,
  defaultOpen = false,
  open: held,
  onOpenChange,
  children,
}: {
  title: string;
  summary?: ReactNode;
  /** The summary speaks of something risky that is on. */
  tone?: 'warn';
  t: string;
  defaultOpen?: boolean;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  children: ReactNode;
}) {
  const id = useId();
  const [own, setOwn] = useState(defaultOpen);
  const open = held ?? own;
  const [seen, setSeen] = useState(open);
  if (open && !seen) setSeen(true);
  return (
    <section>
      <button
        type="button"
        data-t={`fold:${t}`}
        aria-expanded={open}
        aria-controls={id}
        className="-mx-3 flex min-h-11 w-[calc(100%+1.5rem)] items-center gap-2 rounded-lg px-3 text-left text-foreground/80 transition-colors hover:bg-accent/60 hover:text-foreground aria-expanded:text-foreground"
        onClick={() => {
          setOwn(!open);
          onOpenChange?.(!open);
        }}
      >
        <ChevronRightIcon
          className={`size-3.5 shrink-0 text-muted-foreground transition-transform duration-150 motion-reduce:transition-none ${open ? 'rotate-90' : ''}`}
        />
        <span className="shrink-0 text-[13px] font-medium whitespace-nowrap">{title}</span>
        {summary ? (
          <span className={`ml-auto min-w-0 truncate pl-3 text-[13px] tabular-nums ${tone === 'warn' ? 'text-warning' : 'text-muted-foreground'}`}>
            {summary}
          </span>
        ) : null}
      </button>
      <div id={id} hidden={!open} className="pb-3 pl-[22px]">
        {seen ? children : null}
      </div>
    </section>
  );
}

export function AgentModelPicker({
  agent,
  snapshot,
  outline,
  favorites,
  onFavoritesChange,
  onChooseModel,
  onSetEffort,
  onAddVendor,
  onManageRoutes,
}: {
  agent: UiAgent;
  snapshot: UiSnapshot;
  outline?: boolean;
  favorites: string[];
  onFavoritesChange: (favs: string[]) => void;
  onChooseModel: (modelId: string) => void;
  onSetEffort: (effort: string | null) => void;
  onAddVendor: () => void;
  onManageRoutes?: () => void;
}) {
  const { t, plural } = useI18n();
  const { items, providers } = useMemo(() => {
    const enabledRoutes = snapshot.router.routes.filter((r) => r.enabled && r.candidates.length > 0);
    const routeNames = new Set(enabledRoutes.map((r) => r.name));
    const choiceById = new Map(snapshot.choices.map((c) => [c.id, c]));

    const routeItems: ModelPickerItem[] = enabledRoutes.map((r) => {
      const choice = choiceById.get(r.name);
      const tags: string[] = [];
      if (choice?.seesImages) tags.push(t('comp.modelPicker.tagVision'));
      tags.push(
        r.strategy === 'round_robin'
          ? t('comp.modelPicker.strategyRoundRobin')
          : t('comp.modelPicker.strategyFailover'),
        plural(r.candidates.length, {
          one: 'comp.modelPicker.candidateOne',
          other: 'comp.modelPicker.candidateOther',
        }),
      );
      return {
        value: r.name,
        label: r.displayName?.trim() || choice?.name || r.name,
        provider: '__routes__',
        icon: <BrandLogo hint={`${r.name} ${r.displayName ?? ''}`.trim()} w={16} marks={snapshot.marks} />,
        contextWindow: choice?.context ?? undefined,
        tags,
        supportsEffort: (choice?.efforts.length ?? 0) > 0,
      };
    });

    const directItems: ModelPickerItem[] = snapshot.choices
      .filter((c) => !routeNames.has(c.id))
      .map((c) => {
        const tags: string[] = [];
        if (c.seesImages) tags.push(t('comp.modelPicker.tagVision'));
        const isRouteVendor = c.vendorId === 'zenpie';
        return {
          value: c.id,
          label: c.name,
          provider: isRouteVendor ? '__routes__' : c.vendorId,
          icon: <BrandLogo hint={c.id} w={16} marks={snapshot.marks} />,
          contextWindow: c.context ?? undefined,
          tags: tags.length > 0 ? tags : undefined,
          supportsEffort: c.efforts.length > 0,
        };
      });

    const pickerItems: ModelPickerItem[] = [...routeItems, ...directItems];
    const hasRouteGroup = pickerItems.some((item) => item.provider === '__routes__');
    const usedVendorIds = new Set(
      directItems.map((item) => item.provider).filter((id) => id !== '__routes__'),
    );

    const pickerProviders: ModelPickerProvider[] = [
      ...(hasRouteGroup
        ? [
            {
              value: '__routes__',
              label: t('comp.modelPicker.fallbackRoutes'),
              icon: <BrandLogo hint="zenpie" w={18} marks={snapshot.marks} />,
            },
          ]
        : []),
      ...snapshot.choiceVendors
        .filter((v) => usedVendorIds.has(v.id))
        .map((v) => ({
          value: v.id,
          label: v.name,
          icon: <BrandLogo hint={v.name} icon={v.icon} w={18} marks={snapshot.marks} />,
        })),
    ];
    return { items: pickerItems, providers: pickerProviders };
  }, [snapshot.choices, snapshot.choiceVendors, snapshot.marks, snapshot.router.routes, t, plural]);

  if (items.length === 0) {
    return (
      <Button
        variant={outline ? 'outline' : 'ghost'}
        size={outline ? 'md' : 'sm'}
        className={outline ? 'w-full' : '-ml-2 text-muted-foreground'}
        onClick={onAddVendor}
      >
        {agent.modelName ?? t('comp.modelPicker.addVendor')}
      </Button>
    );
  }

  return (
    <ModelPicker
      variant="rail"
      label={t('comp.modelPicker.label')}
      items={items}
      providers={providers}
      value={agent.modelId ?? ''}
      onValueChange={(v) => {
        if (v) onChooseModel(v);
      }}
      favorites={favorites}
      onFavoritesChange={onFavoritesChange}
      efforts={agent.efforts}
      effort={agent.effort ?? undefined}
      onEffortChange={(v) => onSetEffort(v || null)}
    >
      <ModelPicker.Trigger
        data-t={`model:${agent.id}`}
        appearance={outline ? 'outline' : 'ghost'}
        showEffort={agent.efforts.length > 0}
        className={outline ? 'h-9 w-full text-sm' : '-ml-2 max-w-full'}
      />
      <ModelPicker.Content placeholder={t('comp.modelPicker.searchPlaceholder')} align="start">
        {agent.efforts.length > 0 || onManageRoutes ? (
          <ModelPicker.Footer>
            {agent.efforts.length > 0 ? (
              <ModelPicker.Effort
                label={t('comp.modelPicker.effortLabel')}
                unsupportedText={t('comp.modelPicker.effortFixed')}
              />
            ) : (
              <span />
            )}
            {onManageRoutes ? (
              <button
                type="button"
                data-t="manage-routes"
                className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-[12px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                onClick={onManageRoutes}
              >
                <GitBranchIcon className="size-3.5" />
                {t('comp.modelPicker.manageRoutes')}
              </button>
            ) : null}
          </ModelPicker.Footer>
        ) : null}
      </ModelPicker.Content>
    </ModelPicker>
  );
}

export function OfferModelsPicker({
  vendor,
  marks,
  outline,
  onChange,
}: {
  vendor: UiVendorRow;
  marks: Record<string, string>;
  outline?: boolean;
  onChange: (models: string[], on: boolean) => void;
}) {
  const { t, plural } = useI18n();
  const activeIds = useMemo(() => vendor.models.filter((m) => m.on).map((m) => m.id), [vendor.models]);

  if (vendor.models.length === 0) return null;

  const handleChange = (nextVal: unknown) => {
    const next = new Set(Array.isArray(nextVal) ? (nextVal as string[]) : []);
    const prev = new Set(activeIds);
    const added = [...next].filter((id) => !prev.has(id));
    const removed = [...prev].filter((id) => !next.has(id));
    if (added.length > 0) onChange(added, true);
    if (removed.length > 0) onChange(removed, false);
  };

  return (
    <Select multiple value={activeIds} onValueChange={handleChange}>
      <Select.Trigger
        variant={outline ? 'default' : 'ghost'}
        size={outline ? 'md' : 'sm'}
        data-t={`offer:${vendor.id}`}
        aria-label={t('comp.offerModels.aria', { vendor: vendor.title })}
        className={outline ? '' : '-ml-2 max-w-full'}
      >
        <Select.Value>
          {() => (
            <span className="font-medium">
              {plural(activeIds.length, {
                one: 'comp.offerModels.countOne',
                other: 'comp.offerModels.countOther',
              })}
            </span>
          )}
        </Select.Value>
      </Select.Trigger>
      <Select.Content align="start" alignItemWithTrigger={false} className="min-w-64 max-h-80">
        {vendor.models.map((m) => (
          <Select.Item
            key={m.id}
            value={m.id}
            icon={<BrandLogo hint={m.id} w={16} marks={marks} />}
          >
            {m.name}
          </Select.Item>
        ))}
      </Select.Content>
    </Select>
  );
}

/** Holds the last layer of a drawer: a soft line and room above, so the folds read apart from what is set daily. */
export function Folds({ children }: { children: ReactNode }) {
  return (
    <div className="mt-5 border-t border-border/60 pt-2">
      {children}
    </div>
  );
}
