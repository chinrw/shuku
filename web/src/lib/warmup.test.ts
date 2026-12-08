import { afterEach, expect, test, vi } from 'vitest';
import { forAll } from './prop.test-util';
import { uncachedApiRequests, warmUp } from './warmup';

const ORIGIN = 'http://shuku.local';

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

test('keeps read APIs fetched before the takeover that the service worker caches, once each', () => {
	const entries = [
		{ name: `${ORIGIN}/api/search?q=a`, initiatorType: 'fetch', startTime: 10 },
		{ name: `${ORIGIN}/api/search?q=a`, initiatorType: 'fetch', startTime: 10 },
		{ name: `${ORIGIN}/api/archives/3/pages`, initiatorType: 'fetch', startTime: 10 },
		{ name: `${ORIGIN}/api/archives/3/thumbnail?v=ab`, initiatorType: 'img', startTime: 10 },
		{ name: `${ORIGIN}/api/archives/3/progress`, initiatorType: 'fetch', startTime: 10 },
		{ name: `${ORIGIN}/api/admin/status`, initiatorType: 'fetch', startTime: 10 },
		{ name: `http://elsewhere/api/search`, initiatorType: 'fetch', startTime: 10 },
		{ name: `${ORIGIN}/api/recent`, initiatorType: 'fetch', startTime: 200 },
		{ name: `${ORIGIN}/_app/immutable/start.js`, initiatorType: 'script', startTime: 10 }
	];
	expect(uncachedApiRequests(entries, ORIGIN, 100)).toEqual([
		`${ORIGIN}/api/search?q=a`,
		`${ORIGIN}/api/archives/3/pages`
	]);
});

test('SW-6: warmUp disconnects PerformanceObserver automatically after windowMs and via returned stop()', () => {
	vi.useFakeTimers();
	let observerCallback: ((list: { getEntries: () => unknown[] }) => void) | null = null;
	const disconnect = vi.fn();
	const observe = vi.fn();
	class MockObserver {
		constructor(cb: (list: { getEntries: () => unknown[] }) => void) {
			observerCallback = cb;
		}
		observe = observe;
		disconnect = disconnect;
	}
	const fetched = vi.fn().mockResolvedValue(new Response());
	vi.stubGlobal('fetch', fetched);
	vi.stubGlobal('PerformanceObserver', MockObserver);
	vi.stubGlobal('performance', {
		now: () => 100,
		getEntriesByType: () => [{ name: `${ORIGIN}/api/recent`, initiatorType: 'fetch', startTime: 20 }]
	});

	const stop = warmUp(ORIGIN, 5000);
	expect(observe).toHaveBeenCalledWith({ type: 'resource' });
	expect(fetched).toHaveBeenCalledExactlyOnceWith(`${ORIGIN}/api/recent`);

	// 窗口期内接管前发起的在途请求完成时补取且去重。
	observerCallback!({
		getEntries: () => [
			{ name: `${ORIGIN}/api/recent`, initiatorType: 'fetch', startTime: 20 },
			{ name: `${ORIGIN}/api/categories`, initiatorType: 'fetch', startTime: 50 },
			{ name: `${ORIGIN}/api/saved-tags`, initiatorType: 'fetch', startTime: 150 }
		]
	});
	expect(fetched).toHaveBeenCalledTimes(2);
	expect(fetched).toHaveBeenLastCalledWith(`${ORIGIN}/api/categories`);

	vi.advanceTimersByTime(5000);
	expect(disconnect).toHaveBeenCalledOnce();
	stop();
	expect(disconnect).toHaveBeenCalledOnce();
});

test('property: uncachedApiRequests deduplicates and only selects pre-takeover same-origin cacheable fetch APIs', () => {
	const paths = [
		'/api/search?q=a', '/api/recent', '/api/categories', '/api/archives/1',
		'/api/archives/1/pages', '/api/archives/1/file', '/api/admin/status', '/mcp', '/login'
	];
	const initiators = ['fetch', 'img', 'script', 'xmlhttprequest'];
	forAll(
		'warmup-filter',
		(rng) => ({
			before: rng.int(10, 200),
			entries: rng.array(0, 20, (r) => ({
				name: `${r.bool(0.8) ? ORIGIN : 'http://other.local'}${r.pick(paths)}`,
				initiatorType: r.pick(initiators),
				startTime: r.int(0, 300)
			}))
		}),
		({ before, entries }) => {
			const urls = uncachedApiRequests(entries, ORIGIN, before);
			expect(new Set(urls).size).toBe(urls.length);
			for (const url of urls) {
				expect(url.startsWith(ORIGIN + '/api/')).toBe(true);
				expect(url).not.toContain('/admin/');
				expect(url).not.toContain('/file');
				expect(entries.some((e) => e.name === url && e.initiatorType === 'fetch' && e.startTime < before)).toBe(true);
			}
		},
		{ runs: 200 }
	);
});
