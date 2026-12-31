import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  applySavedPluginSettings,
  matchesVendorSettingsSaveSource,
  planNoticeToast,
  resolvePostVendorSettingsSave,
  resolveWaitingAgentHandoff,
  resolveWaitingAgentOnDrawerOpen,
  restoreFocusOutside,
  shouldClearBackgroundWaitingAgent,
  type FocusContainerLike,
  type FocusTargetLike,
  type NoticeSyncState,
} from '../src/drawer-state.ts';
import type { UiPluginSettings } from '../src/types.ts';

function makePluginSettings(overrides: Partial<UiPluginSettings> = {}): UiPluginSettings {
  return {
    plugin: 'provider-opendesign',
    module: 'default',
    title: 'Open Design',
    description: null,
    fields: [
      {
        key: 'device_host',
        label: 'Device host',
        description: null,
        group: null,
        kind: 'text',
        required: true,
        advanced: false,
        default: '',
        placeholder: 'zenpie',
        options: [],
        min: null,
        max: null,
        visibleWhen: null,
      },
    ],
    values: { device_host: '' },
    grantedHosts: ['api.example.com'],
    manifestHosts: ['api.example.com'],
    allowPrivateNetwork: false,
    hasTestAction: true,
    statusSummary: null,
    ...overrides,
  };
}

describe('vendor settings post-save drawer transitions', () => {
  it('closes VendorDrawer after saving when source matches and no agent is waiting', () => {
    const source = { kind: 'vendor' as const, plugin: 'provider-opendesign', id: 'opendesign' };
    const out = resolvePostVendorSettingsSave({
      currentDrawer: source,
      sourceDrawer: source,
      waitingAgent: null,
      nextChoicesCount: 2,
    });

    assert.equal(out.closed, true);
    assert.equal(out.nextDrawer, null);
    assert.equal(out.nextWaitingAgent, null);
    assert.equal(out.nextTab, null);
  });

  it('closes NewVendorDrawer after keyless save when source matches and no agent is waiting', () => {
    const out = resolvePostVendorSettingsSave({
      currentDrawer: { kind: 'new-vendor' },
      sourceDrawer: { kind: 'new-vendor' },
      waitingAgent: null,
      nextChoicesCount: 0,
    });

    assert.equal(out.closed, true);
    assert.equal(out.nextDrawer, null);
    assert.equal(out.nextWaitingAgent, null);
    assert.equal(out.nextTab, null);
  });

  it('preserves waitingAgent on async model refresh after keyless NewVendorDrawer save, then opens Agent confirm drawer', () => {
    const afterSave = resolvePostVendorSettingsSave({
      currentDrawer: { kind: 'new-vendor' },
      sourceDrawer: { kind: 'new-vendor' },
      waitingAgent: 'agent-claude',
      nextChoicesCount: 0,
    });

    assert.equal(afterSave.closed, true);
    assert.equal(afterSave.nextDrawer, null);
    assert.equal(afterSave.nextWaitingAgent, 'agent-claude');
    assert.equal(afterSave.nextTab, null);

    // Subsequent async RefreshProviderModels snapshot arrives with models.
    const handoff = resolveWaitingAgentHandoff(afterSave.nextWaitingAgent, 3);
    assert.equal(handoff.transitioned, true);
    assert.equal(handoff.nextWaitingAgent, null);
    assert.equal(handoff.nextTab, 'agents');
    assert.deepEqual(handoff.nextDrawer, {
      kind: 'agent',
      id: 'agent-claude',
      confirming: true,
    });
  });

  it('preserves waitingAgent on async model refresh after VendorDrawer settings save (e.g. Open Design)', () => {
    const source = { kind: 'vendor' as const, plugin: 'provider-opendesign', id: 'opendesign' };
    const afterSave = resolvePostVendorSettingsSave({
      currentDrawer: source,
      sourceDrawer: source,
      waitingAgent: 'agent-claude',
      nextChoicesCount: 0,
    });

    assert.equal(afterSave.closed, true);
    assert.equal(afterSave.nextDrawer, null);
    assert.equal(afterSave.nextWaitingAgent, 'agent-claude');

    const handoff = resolveWaitingAgentHandoff(afterSave.nextWaitingAgent, 1);
    assert.equal(handoff.transitioned, true);
    assert.deepEqual(handoff.nextDrawer, {
      kind: 'agent',
      id: 'agent-claude',
      confirming: true,
    });
  });

  it('does not clobber sync transition to Agent confirm drawer when models are already present', () => {
    for (const source of [
      { kind: 'new-vendor' as const },
      { kind: 'vendor' as const, plugin: 'provider-ollama', id: 'ollama' },
    ]) {
      const out = resolvePostVendorSettingsSave({
        currentDrawer: source,
        sourceDrawer: source,
        waitingAgent: 'agent-claude',
        nextChoicesCount: 4,
      });

      assert.equal(out.closed, false);
      assert.equal(out.nextWaitingAgent, null);
      assert.equal(out.nextTab, 'agents');
      assert.deepEqual(out.nextDrawer, {
        kind: 'agent',
        id: 'agent-claude',
        confirming: true,
      });
    }
  });

  it('does not clobber an unrelated open drawer if navigation occurred before save resolved', () => {
    const out = resolvePostVendorSettingsSave({
      currentDrawer: { kind: 'ext', key: 'rules:global' },
      sourceDrawer: { kind: 'vendor', plugin: 'provider-opendesign', id: 'opendesign' },
      waitingAgent: null,
      nextChoicesCount: 0,
    });

    assert.equal(out.closed, false);
    assert.deepEqual(out.nextDrawer, { kind: 'ext', key: 'rules:global' });
  });

  it('does not close Vendor B when an in-flight save from Vendor A resolves', () => {
    const vendorA = { kind: 'vendor' as const, plugin: 'provider-opendesign', id: 'opendesign' };
    const vendorB = { kind: 'vendor' as const, plugin: 'provider-ollama', id: 'ollama' };

    assert.equal(matchesVendorSettingsSaveSource(vendorB, vendorA), false);

    const out = resolvePostVendorSettingsSave({
      currentDrawer: vendorB,
      sourceDrawer: vendorA,
      waitingAgent: null,
      nextChoicesCount: 1,
    });

    assert.equal(out.closed, false);
    assert.deepEqual(out.nextDrawer, vendorB);
    assert.equal(out.nextWaitingAgent, null);
    assert.equal(out.nextTab, null);
  });

  it('does not close NewVendorDrawer when an in-flight save from Vendor A resolves', () => {
    const vendorA = { kind: 'vendor' as const, plugin: 'provider-opendesign', id: 'opendesign' };
    const out = resolvePostVendorSettingsSave({
      currentDrawer: { kind: 'new-vendor' },
      sourceDrawer: vendorA,
      waitingAgent: null,
      nextChoicesCount: 1,
    });

    assert.equal(out.closed, false);
    assert.deepEqual(out.nextDrawer, { kind: 'new-vendor' });
  });

  it('does not close Vendor A when an in-flight save from NewVendorDrawer resolves', () => {
    const vendorA = { kind: 'vendor' as const, plugin: 'provider-opendesign', id: 'opendesign' };
    const out = resolvePostVendorSettingsSave({
      currentDrawer: vendorA,
      sourceDrawer: { kind: 'new-vendor' },
      waitingAgent: null,
      nextChoicesCount: 0,
    });

    assert.equal(out.closed, false);
    assert.deepEqual(out.nextDrawer, vendorA);
  });
});

describe('waitingAgent onboarding lifecycle & stale-arm cleanup', () => {
  it('keeps waitingAgent across new-vendor -> vendor -> save -> async models happy path', () => {
    let waiting: string | null = 'agent-claude';

    // NewVendorDrawer hands off to VendorDrawer for newly added keyed provider.
    waiting = resolveWaitingAgentOnDrawerOpen(waiting, {
      kind: 'vendor',
      plugin: 'provider-opendesign',
      id: 'opendesign',
    });
    assert.equal(waiting, 'agent-claude');

    // Reopening new-vendor or the waiting agent itself also preserves waitingAgent.
    assert.equal(resolveWaitingAgentOnDrawerOpen(waiting, { kind: 'new-vendor' }), 'agent-claude');
    assert.equal(
      resolveWaitingAgentOnDrawerOpen(waiting, { kind: 'agent', id: 'agent-claude' }),
      'agent-claude',
    );

    // Save closes VendorDrawer while models refresh asynchronously.
    const saved = resolvePostVendorSettingsSave({
      currentDrawer: { kind: 'vendor', plugin: 'provider-opendesign', id: 'opendesign' },
      sourceDrawer: { kind: 'vendor', plugin: 'provider-opendesign', id: 'opendesign' },
      waitingAgent: waiting,
      nextChoicesCount: 0,
    });
    assert.equal(saved.closed, true);
    assert.equal(saved.nextWaitingAgent, 'agent-claude');

    // Intermediate notice snapshot while vendor fetch is still waiting must NOT clear waitingAgent.
    assert.equal(
      shouldClearBackgroundWaitingAgent({
        waitingAgent: saved.nextWaitingAgent,
        currentDrawer: saved.nextDrawer,
        nextChoicesCount: 0,
        freshError: false,
        waitingFetchSettled: false,
      }),
      false,
    );

    // Async models arrive -> transitions to Agent confirm drawer.
    const handoff = resolveWaitingAgentHandoff(saved.nextWaitingAgent, 2);
    assert.equal(handoff.transitioned, true);
    assert.equal(handoff.nextTab, 'agents');
    assert.deepEqual(handoff.nextDrawer, {
      kind: 'agent',
      id: 'agent-claude',
      confirming: true,
    });
  });

  it('clears waitingAgent when operator moves on to an unrelated drawer', () => {
    for (const nextDrawer of [
      { kind: 'agent' as const, id: 'agent-codex' },
      { kind: 'new-agent' as const },
      { kind: 'ext' as const, key: 'rules:global' },
      { kind: 'kit' as const, id: 'kit-1' },
      { kind: 'new-ext' as const },
      { kind: 'plugin' as const, id: 'usage', title: 'Usage' },
      null,
    ]) {
      const nextWaiting = resolveWaitingAgentOnDrawerOpen('agent-claude', nextDrawer);
      assert.equal(nextWaiting, null);
      // Late model arrival must not hijack the open drawer.
      assert.equal(resolveWaitingAgentHandoff(nextWaiting, 3).transitioned, false);
    }
  });

  it('clears background waitingAgent when async RefreshProviderModels fails or settles with 0 choices', () => {
    // RPC / provider error arrives while drawer is closed.
    assert.equal(
      shouldClearBackgroundWaitingAgent({
        waitingAgent: 'agent-claude',
        currentDrawer: null,
        nextChoicesCount: 0,
        freshError: true,
        waitingFetchSettled: false,
      }),
      true,
    );

    // Vendor fetch transitioned from waiting -> failed/ready with 0 choices while drawer is closed.
    assert.equal(
      shouldClearBackgroundWaitingAgent({
        waitingAgent: 'agent-claude',
        currentDrawer: null,
        nextChoicesCount: 0,
        freshError: false,
        waitingFetchSettled: true,
      }),
      true,
    );

    // Must NOT clear while operator still has a vendor drawer open (e.g. retrying a failed key/URL).
    assert.equal(
      shouldClearBackgroundWaitingAgent({
        waitingAgent: 'agent-claude',
        currentDrawer: { kind: 'vendor', plugin: 'provider-ollama', id: 'ollama' },
        nextChoicesCount: 0,
        freshError: true,
        waitingFetchSettled: true,
      }),
      false,
    );

    // Must NOT clear if choices arrived (handoff handles it instead).
    assert.equal(
      shouldClearBackgroundWaitingAgent({
        waitingAgent: 'agent-claude',
        currentDrawer: null,
        nextChoicesCount: 1,
        freshError: true,
        waitingFetchSettled: true,
      }),
      false,
    );
  });
});

describe('drawer focus restoration on close', () => {
  it('restores focus to outside trigger with preventScroll when active element is inside drawer', () => {
    const saveButton = { id: 'save-plugin-settings' };
    const drawerBox: FocusContainerLike = {
      contains: (node) => node === saveButton,
    };
    const focusCalls: Array<{ preventScroll?: boolean } | undefined> = [];
    const outsideTrigger: FocusTargetLike = {
      isConnected: true,
      focus: (opts) => focusCalls.push(opts),
    };

    const moved = restoreFocusOutside(drawerBox, saveButton, outsideTrigger);
    assert.equal(moved, true);
    assert.deepEqual(focusCalls, [{ preventScroll: true }]);
  });

  it('does not steal focus when active element is already outside or outside trigger is detached', () => {
    const outsideButton = { id: 'outside' };
    const insideButton = { id: 'inside' };
    const drawerBox: FocusContainerLike = {
      contains: (node) => node === insideButton,
    };
    let focused = 0;
    const connectedTrigger: FocusTargetLike = {
      isConnected: true,
      focus: () => {
        focused += 1;
      },
    };
    const detachedTrigger: FocusTargetLike = {
      isConnected: false,
      focus: () => {
        focused += 1;
      },
    };

    assert.equal(restoreFocusOutside(drawerBox, outsideButton, connectedTrigger), false);
    assert.equal(restoreFocusOutside(drawerBox, insideButton, detachedTrigger), false);
    assert.equal(focused, 0);
  });

  it('keeps focus inside drawer when post-save transitions synchronously to Agent confirm drawer', () => {
    const out = resolvePostVendorSettingsSave({
      currentDrawer: { kind: 'new-vendor' },
      sourceDrawer: { kind: 'new-vendor' },
      waitingAgent: 'agent-claude',
      nextChoicesCount: 2,
    });

    let focusedOutside = false;
    const outsideTrigger: FocusTargetLike = {
      isConnected: true,
      focus: () => {
        focusedOutside = true;
      },
    };
    if (out.closed) {
      restoreFocusOutside({ contains: () => true }, {}, outsideTrigger);
    }
    assert.equal(focusedOutside, false);
  });
});

describe('VendorDrawer cached settings freshness on rapid reopen within LEAVE_MS', () => {
  it('updates cached values and grantedHosts immediately so reopening within 260ms shows saved state', () => {
    const before = makePluginSettings({
      values: { device_host: 'old-host' },
      grantedHosts: ['old.example.com'],
    });

    const updated = applySavedPluginSettings(before, {
      values: { device_host: 'zenpie' },
      grantedHosts: ['zenpie.internal'],
    });

    assert.ok(updated);
    assert.deepEqual(updated.values, { device_host: 'zenpie' });
    assert.deepEqual(updated.grantedHosts, ['zenpie.internal']);
    assert.equal(updated.plugin, before.plugin);
    assert.equal(updated.hasTestAction, before.hasTestAction);
    // Original object remains unmutated.
    assert.deepEqual(before.values, { device_host: 'old-host' });
  });

  it('preserves existing grantedHosts when saved payload does not manage allow_hosts', () => {
    const before = makePluginSettings({
      values: { device_host: '' },
      grantedHosts: ['api.example.com'],
    });

    const updated = applySavedPluginSettings(before, {
      values: { device_host: 'zenpie' },
      grantedHosts: null,
    });

    assert.ok(updated);
    assert.deepEqual(updated.values, { device_host: 'zenpie' });
    assert.deepEqual(updated.grantedHosts, ['api.example.com']);
    assert.equal(applySavedPluginSettings(null, { values: {}, grantedHosts: null }), null);
  });
});

describe('ToastSync rapid repeated save notice handling', () => {
  it('shows a fresh toast on rapid repeated save after clearNotice resets lastNotice', () => {
    const msg = 'Saved provider-ollama permissions and settings';
    let state: NoticeSyncState = { shownNotice: null, activeToast: null };

    // 1. First save emits notice.
    const first = planNoticeToast(state, msg);
    assert.deepEqual(first, { kind: 'show', title: msg, closeToastId: null });
    state = { shownNotice: msg, activeToast: { id: 'toast-1', title: msg } };

    // 2. Intermediate snapshot before clearNotice settles must not duplicate.
    assert.deepEqual(planNoticeToast(state, msg), { kind: 'noop' });

    // 3. clearNotice settles -> lastNotice becomes null -> dedupe guard resets while toast-1 stays visible.
    assert.deepEqual(planNoticeToast(state, null), { kind: 'reset' });
    state = { shownNotice: null, activeToast: { id: 'toast-1', title: msg } };

    // 4. Rapid second save within 3.5s emits the same notice -> replaces toast-1 with a fresh toast.
    const second = planNoticeToast(state, msg);
    assert.deepEqual(second, { kind: 'show', title: msg, closeToastId: 'toast-1' });
  });

  it('does not close an unrelated active notice toast when a different notice arrives', () => {
    const state: NoticeSyncState = {
      shownNotice: null,
      activeToast: { id: 'toast-1', title: 'Saved provider-ollama permissions and settings' },
    };

    const next = planNoticeToast(state, 'Saved model routes');
    assert.deepEqual(next, {
      kind: 'show',
      title: 'Saved model routes',
      closeToastId: null,
    });
  });
});
