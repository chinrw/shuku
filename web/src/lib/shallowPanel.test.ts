import { describe, expect, it, vi } from 'vitest';
import { ShallowPanelController } from './shallowPanel.svelte';

vi.mock('$app/navigation', () => ({
	pushState: vi.fn(),
	replaceState: vi.fn()
}));

interface TestState {
	drawer?: number;
	tags?: number;
}

type Sheet = { kind: 'drawer'; id: number } | { kind: 'tags'; id: number };

function sheetEquals(a: Sheet | null, b: Sheet | null): boolean {
	if (a === b) return true;
	if (!a || !b) return false;
	return a.kind === b.kind && a.id === b.id;
}

function toSheetState(value: Sheet | null): TestState {
	if (!value) return {};
	return value.kind === 'drawer' ? { drawer: value.id } : { tags: value.id };
}

function readSheet(state: TestState): Sheet | null {
	if (state.drawer !== undefined) return { kind: 'drawer', id: state.drawer };
	if (state.tags !== undefined) return { kind: 'tags', id: state.tags };
	return null;
}

function createHarness(preserveAcrossRefresh = true) {
	const stack: TestState[] = [{}];
	let index = 0;
	const calls: string[] = [];
	const pushGates: PromiseWithResolvers<void>[] = [];
	const replaceGates: PromiseWithResolvers<void>[] = [];

	const currentState = () => stack[index];

	const controller = new ShallowPanelController<Sheet, TestState>({
		equals: sheetEquals,
		toState: toSheetState,
		preserveAcrossRefresh,
		adapter: {
			pushState: (_url, state) => {
				calls.push(`push:${JSON.stringify(state)}`);
				const gate = Promise.withResolvers<void>();
				pushGates.push(gate);
				return gate.promise.then(() => {
					stack.splice(index + 1);
					stack.push(state);
					index = stack.length - 1;
				});
			},
			replaceState: (_url, state) => {
				calls.push(`replace:${JSON.stringify(state)}`);
				const gate = Promise.withResolvers<void>();
				replaceGates.push(gate);
				return gate.promise.then(() => {
					stack[index] = state;
				});
			},
			back: () => {
				calls.push('back');
				if (index > 0) {
					index -= 1;
					controller.noteNavigation();
					controller.syncFromHistory(readSheet(currentState()));
				}
			}
		}
	});

	controller.syncFromHistory(readSheet(currentState()));

	return {
		controller,
		stack,
		calls,
		pushGates,
		replaceGates,
		currentState,
		readHistory: () => readSheet(currentState()),
		getIndex: () => index,
		setIndex: (next: number) => {
			index = next;
		}
	};
}

const flush = async () => {
	for (let i = 0; i < 6; i++) await Promise.resolve();
};

describe('ShallowPanelController', () => {
	it('awaits in-flight pushState before calling history.back() on rapid close (no orphaned Back entry)', async () => {
		const h = createHarness();
		const afterClose = vi.fn();

		h.controller.open({ kind: 'drawer', id: 42 }, h.readHistory);
		expect(h.controller.current).toEqual({ kind: 'drawer', id: 42 });
		expect(h.calls).toEqual(['push:{"drawer":42}']);

		// User closes immediately before SvelteKit 3's async pushState has settled.
		h.controller.close(h.readHistory, afterClose);
		expect(h.controller.current).toBeNull();
		expect(h.calls).toEqual(['push:{"drawer":42}']);
		expect(afterClose).not.toHaveBeenCalled();

		// Once pushState settles, close() detects the pushed entry and pops it cleanly.
		h.pushGates[0].resolve();
		await flush();

		expect(h.calls).toEqual(['push:{"drawer":42}', 'back']);
		expect(h.getIndex()).toBe(0);
		expect(h.currentState()).toEqual({});
		expect(h.controller.current).toBeNull();
		expect(afterClose).toHaveBeenCalledOnce();
	});

	it('switches between sheets via replaceState and re-anchors in place via replace()', async () => {
		const h = createHarness();
		h.controller.open({ kind: 'tags', id: 5 }, h.readHistory);
		h.pushGates[0].resolve();
		await flush();
		h.controller.syncFromHistory(h.readHistory());
		expect(h.getIndex()).toBe(1);

		// Switching from mobile tags sheet to drawer replaces instead of pushing a second Back entry.
		h.controller.open({ kind: 'drawer', id: 5 }, h.readHistory);
		h.replaceGates[0].resolve();
		await flush();
		h.controller.syncFromHistory(h.readHistory());
		expect(h.getIndex()).toBe(1);
		expect(h.currentState()).toEqual({ drawer: 5 });

		// Re-anchoring drawer after deleting active edition updates route state in place.
		h.controller.replace({ kind: 'drawer', id: 9 }, h.readHistory);
		h.replaceGates[1].resolve();
		await flush();
		h.controller.syncFromHistory(h.readHistory());
		expect(h.getIndex()).toBe(1);
		expect(h.currentState()).toEqual({ drawer: 9 });
		expect(h.controller.current).toEqual({ kind: 'drawer', id: 9 });

		// Single Back closes cleanly back to base entry 0.
		h.controller.close(h.readHistory);
		expect(h.getIndex()).toBe(0);
		expect(h.controller.current).toBeNull();
	});

	it('preserves live open/closed state when refreshAll() clobbers page.state without popstate', async () => {
		const h = createHarness(true);
		h.controller.open({ kind: 'drawer', id: 7 }, h.readHistory);
		h.pushGates[0].resolve();
		await flush();
		h.controller.syncFromHistory(h.readHistory());

		// Simulate refreshAll() restoring pre-refresh empty page.state (no navigation / no popstate).
		h.controller.syncFromHistory(null);
		expect(h.controller.current).toEqual({ kind: 'drawer', id: 7 });
		expect(h.calls).toEqual(['push:{"drawer":7}', 'replace:{"drawer":7}']);
		h.replaceGates[0].resolve();
		await flush();
		h.controller.syncFromHistory(h.readHistory());
		expect(h.controller.current).toEqual({ kind: 'drawer', id: 7 });

		// Real browser Back (with noteNavigation) DOES close the drawer.
		h.controller.noteNavigation();
		h.controller.syncFromHistory(null);
		expect(h.controller.current).toBeNull();

		// Simulate late refreshAll() trying to re-apply stale { drawer: 7 } after drawer was closed.
		h.controller.syncFromHistory({ kind: 'drawer', id: 7 });
		expect(h.controller.current).toBeNull();
		expect(h.calls.at(-1)).toBe('replace:{}');
	});

	it('adopts restored route.state on first syncFromHistory without clobbering history', async () => {
		const calls: string[] = [];
		const replaceGates: PromiseWithResolvers<void>[] = [];
		const controller = new ShallowPanelController<Sheet, TestState>({
			equals: sheetEquals,
			toState: toSheetState,
			preserveAcrossRefresh: true,
			adapter: {
				pushState: (_url, state) => {
					calls.push(`push:${JSON.stringify(state)}`);
				},
				replaceState: (_url, state) => {
					calls.push(`replace:${JSON.stringify(state)}`);
					const gate = Promise.withResolvers<void>();
					replaceGates.push(gate);
					return gate.promise;
				},
				back: () => {
					calls.push('back');
				}
			}
		});

		// First sync on mount with restored shallow route.state (e.g. browser Back or reload)
		// must adopt the restored sheet without firing replaceState('', {}).
		controller.syncFromHistory({ kind: 'drawer', id: 7 }, true);
		expect(controller.current).toEqual({ kind: 'drawer', id: 7 });
		expect(calls).toEqual([]);

		// Subsequent refreshAll() clobber (no navigation) preserves the adopted sheet.
		controller.syncFromHistory(null, true);
		expect(controller.current).toEqual({ kind: 'drawer', id: 7 });
		expect(calls).toEqual(['replace:{"drawer":7}']);
		replaceGates[0].resolve();
		await flush();
	});

	it('preserves programmatic open() before the first syncFromHistory', async () => {
		const calls: string[] = [];
		const pushGates: PromiseWithResolvers<void>[] = [];
		const controller = new ShallowPanelController<Sheet, TestState>({
			equals: sheetEquals,
			toState: toSheetState,
			preserveAcrossRefresh: true,
			adapter: {
				pushState: (_url, state) => {
					calls.push(`push:${JSON.stringify(state)}`);
					const gate = Promise.withResolvers<void>();
					pushGates.push(gate);
					return gate.promise;
				},
				replaceState: (_url, state) => {
					calls.push(`replace:${JSON.stringify(state)}`);
				},
				back: () => {
					calls.push('back');
				}
			}
		});

		controller.open({ kind: 'drawer', id: 12 }, () => null);
		controller.syncFromHistory(null, true);
		expect(controller.current).toEqual({ kind: 'drawer', id: 12 });
		expect(calls).toEqual(['push:{"drawer":12}']);
		pushGates[0].resolve();
		await flush();
	});

	it('ignores history changes when route pathname no longer matches the owning page', async () => {
		const h = createHarness(false);
		h.controller.open({ kind: 'drawer', id: 3 }, h.readHistory);
		h.pushGates[0].resolve();
		await flush();
		h.controller.syncFromHistory(h.readHistory());

		// Another route updates route.state while this component is tearing down -> ignored.
		h.controller.syncFromHistory(null, false);
		expect(h.controller.current).toEqual({ kind: 'drawer', id: 3 });
	});
});
