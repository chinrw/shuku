import { describe, expect, it } from 'vitest';
import { NavHistory, plainClick, readHistoryIndex, readHistoryMeta, type NavStorage } from './navHistory';

function memoryStorage(): NavStorage {
	const map = new Map<string, string>();
	return {
		getItem: (key) => map.get(key) ?? null,
		setItem: (key, value) => void map.set(key, value)
	};
}

describe('NavHistory', () => {
	it('tracks push, in-place chapter replace, and popstate back to series and library', () => {
		const storage = memoryStorage();
		const nav = new NavHistory(storage);

		nav.record({ type: 'enter', routeId: '/', pathname: '/', historyIndex: 100 });
		expect(nav.canGoBack()).toBe(false);
		expect(nav.depth()).toBe(0);
		expect(nav.previousPathname()).toBeNull();

		nav.record({ type: 'link', routeId: '/s/[id]', pathname: '/s/10', historyIndex: 101 });
		expect(nav.canGoBack()).toBe(true);
		expect(nav.depth()).toBe(1);
		expect(nav.previousPathname()).toBe('/');
		expect(nav.previousRouteId()).toBe('/');

		nav.record({ type: 'link', routeId: '/a/[id]/read', pathname: '/a/1/read', historyIndex: 102 });
		expect(nav.depth()).toBe(2);
		expect(nav.previousPathname()).toBe('/s/10');
		expect(nav.previousRouteId()).toBe('/s/[id]');

		// 同系列顺序切话（goto replace）保持同一 historyIndex：原地替换，不增深度，来源仍是 /s/10。
		nav.record({ type: 'goto', routeId: '/a/[id]/read', pathname: '/a/2/read', historyIndex: 102 });
		nav.record({ type: 'goto', routeId: '/a/[id]/read', pathname: '/a/3/read', historyIndex: 102 });
		expect(nav.depth()).toBe(2);
		expect(nav.previousPathname()).toBe('/s/10');

		// 一次 popstate 返回 /s/10 后，/s/10 仍然记得后面有 /（修复旧版 fromLibrary 失效）。
		nav.record({ type: 'popstate', routeId: '/s/[id]', pathname: '/s/10', historyIndex: 101, delta: -1 });
		expect(nav.canGoBack()).toBe(true);
		expect(nav.depth()).toBe(1);
		expect(nav.previousPathname()).toBe('/');

		// 再退一次回到书库根页。
		nav.record({ type: 'popstate', routeId: '/', pathname: '/', historyIndex: 100, delta: -1 });
		expect(nav.canGoBack()).toBe(false);
		expect(nav.depth()).toBe(0);
	});

	it('survives page reload and history.back() return from external offline launcher', () => {
		const storage = memoryStorage();
		const before = new NavHistory(storage);
		before.record({ type: 'enter', routeId: '/', pathname: '/', historyIndex: 200 });
		before.record({ type: 'link', routeId: '/s/[id]', pathname: '/s/7', historyIndex: 201 });
		before.record({ type: 'link', routeId: '/a/[id]/read', pathname: '/a/42/read', historyIndex: 202 });

		// 模拟 F5 刷新或从离线页 history.back() 回到同一 historyIndex=202。
		const reloaded = new NavHistory(storage);
		reloaded.record({ type: 'enter', routeId: '/a/[id]/read', pathname: '/a/42/read', historyIndex: 202 });
		expect(reloaded.canGoBack()).toBe(true);
		expect(reloaded.depth()).toBe(2);
		expect(reloaded.previousPathname()).toBe('/s/7');

		// 模拟冷启动 / 跨服重新进入一个全新的 historyIndex=900：必须重置深度为 0。
		const freshLaunch = new NavHistory(storage);
		freshLaunch.record({ type: 'enter', routeId: '/a/[id]/read', pathname: '/a/42/read', historyIndex: 900, navigationIndex: 900 });
		expect(freshLaunch.canGoBack()).toBe(false);
		expect(freshLaunch.depth()).toBe(0);
		expect(freshLaunch.previousPathname()).toBeNull();
	});

	it('preserves depth when reloading (F5) while a topmost shallow panel is open', () => {
		const storage = memoryStorage();
		const before = new NavHistory(storage);
		before.record({ type: 'enter', routeId: '/', pathname: '/', historyIndex: 100, navigationIndex: 100 });
		before.record({ type: 'link', routeId: '/s/[id]', pathname: '/s/10', historyIndex: 101, navigationIndex: 101 });
		before.record({ type: 'link', routeId: '/a/[id]/read', pathname: '/a/5/read', historyIndex: 102, navigationIndex: 102 });

		// 阅读器打开详情面板 pushState 后 historyIndex=103 > 102，但 navigationIndex 仍为 102；此时 F5 刷新不应归零。
		const reloaded = new NavHistory(storage);
		reloaded.record({ type: 'enter', routeId: '/a/[id]/read', pathname: '/a/5/read', historyIndex: 103, navigationIndex: 102 });
		expect(reloaded.canGoBack()).toBe(true);
		expect(reloaded.depth()).toBe(2);
		expect(reloaded.previousPathname()).toBe('/s/10');
	});

	it('realigns cursor cleanly after shallow Forward and Back route synchronization', () => {
		const nav = new NavHistory(memoryStorage());
		nav.record({ type: 'enter', routeId: '/', pathname: '/', historyIndex: 100, navigationIndex: 100 });
		nav.record({ type: 'link', routeId: '/s/[id]', pathname: '/s/10', historyIndex: 101, navigationIndex: 101 });
		nav.record({ type: 'link', routeId: '/a/[id]/read', pathname: '/a/5/read', historyIndex: 102, navigationIndex: 102 });
		// 面板切到 Ch6（replace at 102），浏览器 Forward 到残留 103 触发 goto(Ch5, { replace: true })，再 Back 到 102 触发 goto(Ch6, { replace: true })。
		nav.record({ type: 'goto', routeId: '/a/[id]/read', pathname: '/a/6/read', historyIndex: 102, navigationIndex: 102 });
		nav.record({ type: 'goto', routeId: '/a/[id]/read', pathname: '/a/5/read', historyIndex: 103, navigationIndex: 102 });
		expect(nav.depth()).toBe(3);
		nav.record({ type: 'goto', routeId: '/a/[id]/read', pathname: '/a/6/read', historyIndex: 102, navigationIndex: 102 });
		expect(nav.depth()).toBe(2);
		expect(nav.previousPathname()).toBe('/s/10');
	});

	it('aligns popstate landing on a shallow overlay entry such as BookDrawer', () => {
		const nav = new NavHistory(memoryStorage());
		nav.record({ type: 'enter', routeId: '/', pathname: '/', historyIndex: 300 });
		// 假设 BookDrawer 通过 pushState 占用了 301，然后从抽屉进入阅读器 302。
		nav.record({ type: 'link', routeId: '/a/[id]/read', pathname: '/a/9/read', historyIndex: 302 });
		expect(nav.depth()).toBe(1);
		expect(nav.previousPathname()).toBe('/');

		// 从阅读器返回落到 301（开着 BookDrawer 的 /）：应归位到 300 对应的 /，深度归 0。
		nav.record({ type: 'popstate', routeId: '/', pathname: '/', historyIndex: 301, delta: -1 });
		expect(nav.depth()).toBe(0);
		expect(nav.canGoBack()).toBe(false);
	});

	it('truncates forward stack when pushing a new route after going back', () => {
		const nav = new NavHistory(memoryStorage());
		nav.record({ type: 'enter', routeId: '/', pathname: '/', historyIndex: 400 });
		nav.record({ type: 'link', routeId: '/s/[id]', pathname: '/s/1', historyIndex: 401 });
		nav.record({ type: 'popstate', routeId: '/', pathname: '/', historyIndex: 400, delta: -1 });
		nav.record({ type: 'link', routeId: '/a/[id]', pathname: '/a/5', historyIndex: 401 });
		expect(nav.depth()).toBe(1);
		expect(nav.previousPathname()).toBe('/');
	});

	it('keeps depth 0 across /login replace redirect and fallback replace', () => {
		const nav = new NavHistory(memoryStorage());
		nav.record({ type: 'enter', routeId: '/login', pathname: '/login', historyIndex: 500 });
		nav.record({ type: 'goto', routeId: '/a/[id]/read', pathname: '/a/8/read', historyIndex: 500 });
		expect(nav.canGoBack()).toBe(false);
		expect(nav.depth()).toBe(0);
		// 直达页点返回做 replace 到 / 后仍是深度 0。
		nav.record({ type: 'goto', routeId: '/', pathname: '/', historyIndex: 500 });
		expect(nav.canGoBack()).toBe(false);
	});
});

describe('plainClick and readHistoryIndex', () => {
	it('accepts only unmodified primary mouse clicks', () => {
		expect(plainClick({ button: 0, ctrlKey: false, metaKey: false, shiftKey: false, altKey: false })).toBe(true);
		expect(plainClick({ button: 1, ctrlKey: false, metaKey: false, shiftKey: false, altKey: false })).toBe(false);
		expect(plainClick({ button: 0, ctrlKey: true, metaKey: false, shiftKey: false, altKey: false })).toBe(false);
		expect(plainClick({ button: 0, ctrlKey: false, metaKey: true, shiftKey: false, altKey: false })).toBe(false);
		expect(plainClick({ button: 0, ctrlKey: false, metaKey: false, shiftKey: true, altKey: false })).toBe(false);
		expect(plainClick({ button: 0, ctrlKey: false, metaKey: false, shiftKey: false, altKey: true })).toBe(false);
	});

	it('reads SvelteKit 3 historyIndex and navigationIndex safely', () => {
		expect(readHistoryIndex({ 'sveltekit:metadata': { historyIndex: 12345 }, __shukuServer: 's1' })).toBe(12345);
		expect(readHistoryMeta({ 'sveltekit:metadata': { historyIndex: 103, navigationIndex: 102 } })).toEqual({
			historyIndex: 103,
			navigationIndex: 102
		});
		expect(readHistoryIndex(null)).toBeNull();
		expect(readHistoryIndex({})).toBeNull();
		expect(readHistoryIndex({ 'sveltekit:metadata': { historyIndex: 'bad' } })).toBeNull();
	});
});
