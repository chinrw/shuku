import { afterEach, describe, expect, it, vi } from 'vitest';
import { OFFLINE_CACHES } from '../service-worker/routes';
import type { LogEntry } from './admin';
import { archive } from './api';
import { forgetOfflineData, logout } from './auth';
import { libraryHref, parseCategory, parseFilter, parseOrder, parsePage, parseSort } from './libraryUrl';
import { parseId } from './load';
import { appendLogs, LOG_LIMIT } from './logBuffer';
import {
	forgetMembers,
	memberMark,
	membersOf,
	pending,
	pendingKey,
	reconcileMembers,
	setMember
} from './membership.svelte';
import { forAll, forAllAsync } from './prop.test-util';
import { artistQueries, relatedQueries } from './related';
import { savedTagStore } from './savedTags.svelte';
import { WheelTurner } from './wheelTurn';
import { MAX_ZOOM, NO_ZOOM, panBy, zoomAt } from './zoom';

afterEach(() => {
	forgetMembers();
	pending.clear();
	vi.unstubAllGlobals();
});

describe('SW-2b: auth cache purge when controller is null (Shift-Reload)', () => {
	it('waits for active SW forget ack via MessageChannel before deleting offline caches on logout without controller', async () => {
		const order: string[] = [];
		const swGate = Promise.withResolvers<void>();
		const activePost = vi.fn((msg: unknown, ports?: MessagePort[]) => {
			order.push(`sw:${String(msg)}`);
			void swGate.promise.then(() => {
				order.push('sw:done');
				ports?.[0]?.postMessage('done');
			});
		});
		vi.stubGlobal('caches', {
			delete: vi.fn(async (name: string) => {
				order.push(`delete:${name}`);
				return true;
			})
		});
		vi.stubGlobal('navigator', {
			serviceWorker: {
				controller: null,
				getRegistration: async () => ({ active: { postMessage: activePost } })
			}
		});
		vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response(null, { status: 204 })));

		let done = false;
		const loggingOut = logout().then(() => {
			done = true;
		});
		await new Promise((r) => setTimeout(r, 10));
		expect(activePost).toHaveBeenCalledOnce();
		expect(done).toBe(false);

		swGate.resolve();
		await loggingOut;
		expect(done).toBe(true);
		expect(order).toEqual([
			'sw:forget',
			'sw:done',
			...OFFLINE_CACHES.map((name) => `delete:${name}`)
		]);
	});

	it('sends forget over MessageChannel when SW controller is active and resolves on ack', async () => {
		const postMessage = vi.fn((msg: unknown, ports?: MessagePort[]) => {
			if (msg === 'forget' && ports?.[0]) ports[0].postMessage('done');
		});
		const cacheDelete = vi.fn();
		vi.stubGlobal('caches', { delete: cacheDelete });
		vi.stubGlobal('navigator', { serviceWorker: { controller: { postMessage } } });

		await forgetOfflineData();
		expect(postMessage).toHaveBeenCalledOnce();
		expect(cacheDelete).not.toHaveBeenCalled();
	});
});

describe('WEB-6b & Phase D perf: membership reconciliation and per-archive bucketing', () => {
	it('reconciles stale local membership overrides on fresh archive detail load while keeping in-flight edits', async () => {
		setMember(42, 2, true);
		expect(membersOf(42, [])).toEqual([2]);

		// 设备 B 从服务端移出了分类 2，设备 A 重新拉取详情拿到 categories: []。
		vi.stubGlobal(
			'fetch',
			vi.fn().mockResolvedValue(
				Response.json({
					id: 42, title: '书', page_count: 10, is_new: false, progress: null, cover_url: '',
					date_added: 0, source_url: null, tags: [], categories: [], series: null,
					summary: '', file_size: 0, path: '1.cbz', missing: false, deletable: false
				})
			)
		);
		await archive(fetch, 42);
		expect(membersOf(42, [])).toEqual([]);

		// 拉取详情期间发生的本地修改（pending 或 mark 之后）不得被旧详情抹掉。
		const mark = memberMark();
		setMember(42, 3, true);
		pending.add(pendingKey(42, 4));
		setMember(42, 4, true);
		reconcileMembers(42, [], mark);
		expect(membersOf(42, []).sort((a, b) => a - b)).toEqual([3, 4]);
	});

	it('property: random membership edits and reconciliations keep per-archive isolation and fresh detail truth', () => {
		forAll(
			'membership-state',
			(rng) =>
				rng.array(1, 25, (r) => ({
					kind: r.pick(['set', 'reconcile', 'forget'] as const),
					archive: r.int(1, 5),
					category: r.int(1, 4),
					member: r.bool(),
					server: r.array(0, 3, (rc) => rc.int(1, 4))
				})),
			(ops) => {
				forgetMembers();
				const local = new Map<number, Map<number, boolean>>();
				for (const op of ops) {
					if (op.kind === 'forget') {
						forgetMembers();
						local.clear();
					} else if (op.kind === 'set') {
						setMember(op.archive, op.category, op.member);
						let m = local.get(op.archive);
						if (!m) {
							m = new Map();
							local.set(op.archive, m);
						}
						m.set(op.category, op.member);
					} else {
						const mark = memberMark();
						const serverUnique = [...new Set(op.server)];
						reconcileMembers(op.archive, serverUnique, mark);
						const m = local.get(op.archive);
						if (m) {
							const present = new Set(serverUnique);
							for (const [cat, val] of [...m]) {
								if (val !== present.has(cat)) m.delete(cat);
							}
						}
						// 对刚拉取到的新鲜详情，membersOf 必须与服务端分类集合完全一致。
						const actual = new Set(membersOf(op.archive, serverUnique));
						expect(actual).toEqual(new Set(serverUnique));
					}
					// 任意时刻未修改过的归档返回原数组引用（零拷贝）。
					const untouched = [99];
					expect(membersOf(999, untouched)).toBe(untouched);
				}
			},
			{ runs: 150 }
		);
	});
});

describe('WEB-6c: savedTags.ensure() retries after dropped concurrent fetch', () => {
	it('does not leave loaded stuck true when ensure() is dropped during a failed toggle()', async () => {
		vi.resetModules();
		const { savedTagStore: freshStore } = await import('./savedTags.svelte');
		const store = freshStore();
		const initialGet = Promise.withResolvers<Response>();
		let getCalls = 0;
		vi.stubGlobal(
			'fetch',
			vi.fn((url: string, init?: RequestInit) => {
				if (url === '/api/saved-tags' && !init?.method) {
					getCalls++;
					if (getCalls === 1) return initialGet.promise;
					if (getCalls === 2) return Promise.reject(new Error('offline-fallback'));
					return Promise.resolve(Response.json({ tags: ['a', 'b'] }));
				}
				return Promise.reject(new Error('offline-write'));
			})
		);

		const firstEnsure = store.ensure();
		// ensure() 在途期间触发 toggle，且写请求和回退读取都失败。
		store.toggle('x');
		await new Promise((r) => setTimeout(r, 0));
		initialGet.resolve(Response.json({ tags: ['a', 'b'] }));
		await firstEnsure;
		// 首次 ensure() 因版本冲突被丢弃，但 loaded 不能卡死在 true；再次 ensure() 必须成功取回。
		await store.ensure();
		expect(store.tags).toEqual(['a', 'b']);
	});

	it('deduplicates concurrent ensure() calls while in flight', async () => {
		vi.resetModules();
		const { savedTagStore: freshStore } = await import('./savedTags.svelte');
		const store = freshStore();
		const inflight = Promise.withResolvers<Response>();
		const mockFetch = vi.fn(() => inflight.promise);
		vi.stubGlobal('fetch', mockFetch);

		const a = store.ensure();
		const b = store.ensure();
		expect(mockFetch).toHaveBeenCalledOnce();
		inflight.resolve(Response.json({ tags: ['artist:alpha'] }));
		await Promise.all([a, b]);
		expect(store.tags).toEqual(['artist:alpha']);
		expect(savedTagStore).toBeDefined();
	});
});

describe('WEB-4 / WEB-6: parseId, zoom, wheelTurn, libraryUrl, logBuffer, related properties', () => {
	it('property: parseId accepts only canonical positive safe integers', () => {
		const samples = [
			'0', '-1', '-999', '', ' ', ' 1', '1 ', '1.5', '1e2', '0x10', 'abc',
			'9007199254740992', '1', '42', '9007199254740991'
		];
		forAll(
			'parse-id',
			(rng) => (rng.bool(0.5) ? rng.pick(samples) : String(rng.int(-100, 100_000))),
			(raw) => {
				const valid = /^\d+$/.test(raw) && Number.isSafeInteger(Number(raw)) && Number(raw) > 0;
				if (valid) {
					expect(parseId(raw)).toBe(Number(raw));
				} else {
					expect(() => parseId(raw)).toThrow();
				}
			},
			{ runs: 200 }
		);
	});

	it('property: zoomAt and panBy keep scale in [1, MAX_ZOOM] and viewport covered without whitespace', () => {
		forAll(
			'zoom-bounds',
			(rng) => ({
				width: rng.int(100, 2400),
				height: rng.int(100, 2400),
				ops: rng.array(1, 15, (r) => ({
					zoom: r.bool(),
					factor: r.int(25, 400) / 100,
					px: r.int(0, 2400),
					py: r.int(0, 2400),
					dx: r.int(-1000, 1000),
					dy: r.int(-1000, 1000)
				}))
			}),
			({ width, height, ops }) => {
				let z = NO_ZOOM;
				for (const op of ops) {
					z = op.zoom
						? zoomAt(z, op.factor, op.px % width, op.py % height, width, height)
						: panBy(z, op.dx, op.dy, width, height);
					expect(z.scale).toBeGreaterThanOrEqual(1);
					expect(z.scale).toBeLessThanOrEqual(MAX_ZOOM);
					expect(z.x).toBeLessThanOrEqual(0);
					expect(z.x).toBeGreaterThanOrEqual(width * (1 - z.scale) - 1e-6);
					expect(z.y).toBeLessThanOrEqual(0);
					expect(z.y).toBeGreaterThanOrEqual(height * (1 - z.scale) - 1e-6);
					if (z.scale === 1) expect(z).toEqual(NO_ZOOM);
				}
			},
			{ runs: 200 }
		);
	});

	it('property: WheelTurner turns at most once per continuous gesture and never when gesture started off-edge', () => {
		forAll(
			'wheel-turner',
			(rng) => ({
				startedAtEdge: rng.bool(),
				deltas: rng.array(1, 20, (r) => r.int(-120, 120)),
				discrete: rng.bool()
			}),
			({ startedAtEdge, deltas, discrete }) => {
				const turner = new WheelTurner();
				let turns = 0;
				let t = 1000;
				for (let i = 0; i < deltas.length; i++) {
					const edge = i === 0 ? startedAtEdge : true;
					const out = turner.feed(deltas[i], t, edge, discrete);
					if (out !== 0) turns++;
					t += 40; // < 150ms 属于同一次手势。
				}
				if (!startedAtEdge) expect(turns).toBe(0);
				else expect(turns).toBeLessThanOrEqual(1);
			},
			{ runs: 200 }
		);
	});

	it('property: libraryUrl, logBuffer and relatedQueries respect bounds and prototype safety', async () => {
		await forAllAsync(
			'web4-helpers',
			(rng) => ({
				pageRaw: rng.pick([null, '0', '-1', '1', '500', '1000001', 'abc', String(rng.int(1, 10000))]),
				catRaw: rng.pick([null, '0', '-3', '5', '1.5', 'constructor']),
				filterRaw: rng.pick([null, 'new', 'reading', 'toString', '__proto__', 'constructor', 'bogus']),
				sortRaw: rng.pick([null, 'title', 'date', 'pages', 'ns:artist', 'ns: ', 'bad']),
				orderRaw: rng.pick([null, 'asc', 'desc', 'up']),
				logBatches: rng.array(1, 5, (r) => r.int(1, 350)),
				groups: rng.array(0, 10, (r) => ({
					namespace: r.pick(['series', 'artist', 'group', 'parody', 'publisher', 'other']),
					values: r.array(1, 3, (rv) => rv.pick(['a', 'b', 'original', 'c']))
				}))
			}),
			async ({ pageRaw, catRaw, filterRaw, sortRaw, orderRaw, logBatches, groups }) => {
				const p = parsePage(pageRaw);
				expect(p).toBeGreaterThanOrEqual(1);
				expect(p).toBeLessThanOrEqual(1_000_000);
				const c = parseCategory(catRaw);
				if (c !== null) expect(c).toBeGreaterThan(0);
				const f = parseFilter(filterRaw);
				expect(f === null || ['new', 'unread', 'reading', 'finished', 'untagged'].includes(f)).toBe(true);
				const s = parseSort(sortRaw) ?? 'date';
				const o = parseOrder(orderRaw);
				const href = libraryHref({ q: '', sort: s, order: o, category: c, filter: f, page: p });
				expect(href.startsWith('/?')).toBe(true);

				let buf: LogEntry[] = [];
				let seq = 1;
				for (const count of logBatches) {
					const batch: LogEntry[] = Array.from({ length: count }, () => ({
						seq: seq++,
						time: 0,
						level: 'info',
						message: ''
					}));
					buf = appendLogs(buf, batch);
					expect(buf.length).toBeLessThanOrEqual(LOG_LIMIT);
					for (let i = 1; i < buf.length; i++) expect(buf[i].seq).toBeGreaterThan(buf[i - 1].seq);
				}

				expect(relatedQueries(groups).length).toBeLessThanOrEqual(4);
				expect(artistQueries(groups).length).toBeLessThanOrEqual(2);
			},
			{ runs: 120 }
		);
	});
});
