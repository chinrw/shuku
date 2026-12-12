import { afterEach, describe, expect, it, vi } from 'vitest';
import { OFFLINE_CACHES, OFFLINE_HEADER } from '../service-worker/routes';
import type { LogEntry } from './admin';
import { archive, setCategoryMember } from './api';
import { forgetOfflineData, logout } from './auth';
import {
	clearLibraryCache,
	currentLibraryShellGeneration,
	getLibraryShell,
	LIBRARY_SHELL_TTL_MS,
	setLibraryShell,
	updateCachedCategories,
	type LibraryShell
} from './libraryCache';
import { libraryHref, parseCategory, parseFilter, parseOrder, parsePage, parseSort } from './libraryUrl';
import { parseId } from './load';
import { appendLogs, LOG_LIMIT } from './logBuffer';
import {
	forgetMembers,
	isMember,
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
	clearLibraryCache();
	forgetMembers();
	pending.clear();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

describe('P0#1, P1#5, P1#8 & P2#2: libraryCache cross-route isolation, TTL and logout clearing', () => {
	const shellA: LibraryShell = {
		categories: [],
		newCount: 3,
		pinnedTags: ['artist:a'],
		libraryName: '书库A'
	};
	const shellB: LibraryShell = {
		categories: [],
		newCount: 7,
		pinnedTags: ['artist:b'],
		libraryName: '书库B'
	};

	it('isolates cross-route stale loads (new arrives first, old arrives second), enforces TTL, and clears on logout', async () => {
		const t0 = 10_000;
		const oldGen = currentLibraryShellGeneration();
		setLibraryShell(oldGen, shellA, t0);
		expect(getLibraryShell('/', t0 + 1000)).toEqual(shellA);

		const updatedCat = [{ id: 1, name: '收藏', pinned: true, dynamic: false, count: 2, bookmark: true, duplicates: false }];
		updateCachedCategories(updatedCat);
		expect(getLibraryShell('/', t0 + 2000)?.categories).toEqual(updatedCat);

		// 跨路由进入：getLibraryShell('/a/1') 立即递增代次并清空缓存，随后取新代次发起新加载。
		// 新响应先到写入 shellB，跨路由前在途的旧响应后到（持 oldGen）被严格丢弃。
		expect(getLibraryShell('/a/1', t0 + 3000)).toBeNull();
		const newGen = currentLibraryShellGeneration();
		expect(newGen).toBeGreaterThan(oldGen);
		setLibraryShell(newGen, shellB, t0 + 3100);
		setLibraryShell(oldGen, shellA, t0 + 3200);
		expect(getLibraryShell('/', t0 + 3300)).toEqual(shellB);

		// 短 TTL 内复用，到期后自动失效并推进代次。
		expect(getLibraryShell('/', t0 + 3100 + LIBRARY_SHELL_TTL_MS - 1)).toEqual(shellB);
		const preExpireGen = currentLibraryShellGeneration();
		expect(getLibraryShell('/', t0 + 3100 + LIBRARY_SHELL_TTL_MS)).toBeNull();
		expect(currentLibraryShellGeneration()).toBeGreaterThan(preExpireGen);
		setLibraryShell(preExpireGen, shellB, t0 + 3100 + LIBRARY_SHELL_TTL_MS + 1);
		expect(getLibraryShell('/', t0 + 3100 + LIBRARY_SHELL_TTL_MS + 2)).toBeNull();

		// clearLibraryCache 推进代次后，旧代次的晚到响应绝不回填。
		const staleGen = currentLibraryShellGeneration();
		clearLibraryCache();
		setLibraryShell(staleGen, shellA, t0 + 40_000);
		expect(getLibraryShell('/', t0 + 40_001)).toBeNull();

		// 登出即使在有 SW controller 接管时也必须清空 libraryCache。
		setLibraryShell(currentLibraryShellGeneration(), shellA, t0 + 50_000);
		vi.stubGlobal('navigator', { serviceWorker: { controller: { postMessage: vi.fn() } } });
		vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response(null, { status: 204 })));
		await logout();
		expect(getLibraryShell('/', t0 + 50_001)).toBeNull();
	});
});

describe('SW-2b & P1#1: active SW is sole cache cleaner; direct caches.delete only when no active SW', () => {
	it('delegates to active SW under Shift-Reload and never calls page-side caches.delete on ok, failed, or timeout', async () => {
		const swGate = Promise.withResolvers<void>();
		const activePost = vi.fn((msg: unknown, ports?: MessagePort[]) => {
			if (msg === 'forget') void swGate.promise.then(() => ports?.[0]?.postMessage({ ok: true }));
		});
		const cacheDelete = vi.fn();
		vi.stubGlobal('caches', { delete: cacheDelete });
		vi.stubGlobal('navigator', {
			serviceWorker: {
				controller: null,
				getRegistration: async () => ({ active: { postMessage: activePost } })
			}
		});
		vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response(null, { status: 204 })));

		let done = false;
		const loggingOut = logout().then(() => { done = true; });
		await new Promise((r) => setTimeout(r, 10));
		expect(activePost).toHaveBeenCalledOnce();
		expect(done).toBe(false);

		swGate.resolve();
		await loggingOut;
		expect(done).toBe(true);
		expect(cacheDelete).not.toHaveBeenCalled();

		// Worker 回 { ok: false } 时仍返回 'failed'，绝不越权在页面侧 caches.delete。
		vi.stubGlobal('navigator', {
			serviceWorker: {
				controller: null,
				getRegistration: async () => ({
					active: {
						postMessage: (_msg: unknown, ports?: MessagePort[]) => ports?.[0]?.postMessage({ ok: false })
					}
				})
			}
		});
		expect(await forgetOfflineData()).toBe('failed');
		expect(cacheDelete).not.toHaveBeenCalled();

		// Worker 超时时返回 'timeout'，同样绝不越权在页面侧 caches.delete 破坏 #sizes。
		vi.useFakeTimers();
		vi.stubGlobal('navigator', {
			serviceWorker: {
				controller: null,
				getRegistration: async () => ({ active: { postMessage: () => {} } })
			}
		});
		const timedOut = forgetOfflineData(1500);
		await vi.advanceTimersByTimeAsync(1500);
		expect(await timedOut).toBe('timeout');
		expect(cacheDelete).not.toHaveBeenCalled();
		vi.useRealTimers();
	});

	it('directly deletes OFFLINE_CACHES only when no active Service Worker exists', async () => {
		const deleted: string[] = [];
		vi.stubGlobal('caches', {
			delete: vi.fn(async (name: string) => {
				deleted.push(name);
				return true;
			})
		});
		vi.stubGlobal('navigator', {
			serviceWorker: { controller: null, getRegistration: async () => ({ active: null }) }
		});
		expect(await forgetOfflineData()).toBe('direct');
		expect(deleted).toEqual([...OFFLINE_CACHES]);
	});

	it('sends forget over MessageChannel when SW controller is active and returns ok without page-side caches.delete', async () => {
		const postMessage = vi.fn((msg: unknown, ports?: MessagePort[]) => {
			if (msg === 'forget' && ports?.[0]) ports[0].postMessage({ ok: true });
		});
		const cacheDelete = vi.fn();
		vi.stubGlobal('caches', { delete: cacheDelete });
		vi.stubGlobal('navigator', { serviceWorker: { controller: { postMessage } } });

		expect(await forgetOfflineData()).toBe('ok');
		expect(postMessage).toHaveBeenCalledOnce();
		expect(cacheDelete).not.toHaveBeenCalled();
	});

	it('R3-P1#2: logout still invokes forgetOfflineData when clients.claim() attaches controller while DELETE is in flight', async () => {
		const deleteGate = Promise.withResolvers<Response>();
		const postMessage = vi.fn((msg: unknown, ports?: MessagePort[]) => {
			if (msg === 'forget' && ports?.[0]) ports[0].postMessage({ ok: true });
		});
		const cacheDelete = vi.fn();
		const serviceWorker: {
			controller: { postMessage: typeof postMessage } | null;
			getRegistration: () => Promise<{ active: null }>;
		} = {
			controller: null,
			getRegistration: async () => ({ active: null })
		};
		vi.stubGlobal('caches', { delete: cacheDelete });
		vi.stubGlobal('navigator', { serviceWorker });
		vi.stubGlobal('fetch', vi.fn().mockReturnValue(deleteGate.promise));

		const loggingOut = logout();
		await Promise.resolve();
		// DELETE 已在无 controller 状态下发出，此时 SW 刚通过 clients.claim() 接管页面。
		serviceWorker.controller = { postMessage };
		deleteGate.resolve(new Response(null, { status: 204 }));
		await loggingOut;

		expect(postMessage).toHaveBeenCalledOnce();
		expect(postMessage.mock.calls[0][0]).toBe('forget');
		expect(cacheDelete).not.toHaveBeenCalled();
	});
});

describe('WEB-6b, P1#5 & Phase D perf: membership reconciliation and per-archive bucketing', () => {
	const detailBody = (categories: number[]) => ({
		id: 42, title: '书', page_count: 10, is_new: false, progress: null, cover_url: '',
		date_added: 0, source_url: null, tags: [], categories, series: null,
		summary: '', file_size: 0, path: '1.cbz', missing: false, deletable: false
	});

	it('reconciles fresh online detail, ignores offline SW fallback, and protects confirmed PUT against pre-write stale GET', async () => {
		setMember(42, 2, true);
		expect(membersOf(42, [])).toEqual([2]);

		// 离线缓存回退（带 OFFLINE_HEADER）不得清理已提交的本地覆盖。
		vi.stubGlobal(
			'fetch',
			vi.fn().mockResolvedValue(
				new Response(JSON.stringify(detailBody([])), {
					status: 200,
					headers: { 'content-type': 'application/json', [OFFLINE_HEADER]: '1' }
				})
			)
		);
		await archive(fetch, 42);
		expect(membersOf(42, [])).toEqual([2]);

		// 来自服务端的新鲜详情（无 OFFLINE_HEADER）清理冲突的旧覆盖。
		vi.stubGlobal('fetch', vi.fn().mockResolvedValue(Response.json(detailBody([]))));
		await archive(fetch, 42);
		expect(membersOf(42, [])).toEqual([]);

		// P1#5 竞态：PUT 在途期间发起的旧 GET 晚于 PUT 确认返回，不得撤销刚确认的分类标记。
		const staleGetRes = Promise.withResolvers<Response>();
		vi.stubGlobal(
			'fetch',
			vi.fn((url: string, init?: RequestInit) => {
				if (init?.method === 'PUT') return Promise.resolve(new Response(null, { status: 204 }));
				if (url === '/api/archives/42') return staleGetRes.promise;
				return Promise.resolve(Response.json(detailBody([])));
			})
		);
		setMember(42, 5, true);
		pending.add(pendingKey(42, 5));
		const staleGet = archive(fetch, 42); // 在 PUT 确认前取 mark。
		await setCategoryMember(5, 42, true); // 确认后推进 rev。
		pending.delete(pendingKey(42, 5));
		staleGetRes.resolve(Response.json(detailBody([]))); // 旧 GET 返回空分类。
		await staleGet;
		expect(membersOf(42, [])).toEqual([5]);

		// 拉取详情期间发生的本地修改（pending 或 mark 之后）不得被旧详情抹掉，而早于 mark 的 5 被新鲜空详情清理。
		const mark = memberMark();
		setMember(42, 3, true);
		pending.add(pendingKey(42, 4));
		setMember(42, 4, true);
		reconcileMembers(42, [], mark);
		expect(membersOf(42, []).sort((a, b) => a - b)).toEqual([3, 4]);
	});

	it('property: random membership edits and reconciliations match reference model on every archive at every step', () => {
		const applyRef = (ref: Map<number, Map<number, boolean>>, archiveId: number, loaded: number[]) => {
			const result = new Set(loaded);
			const m = ref.get(archiveId);
			if (m) {
				for (const [cat, on] of m) {
					if (on) result.add(cat);
					else result.delete(cat);
				}
			}
			return result;
		};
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
				const baseLoaded = [1, 3];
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
						expect(new Set(membersOf(op.archive, serverUnique))).toEqual(new Set(serverUnique));
					}
					// 每步对全部归档与参考模型做严格集合相等比对（杜绝空转）。
					for (let id = 1; id <= 5; id++) {
						const expected = applyRef(local, id, baseLoaded);
						expect(new Set(membersOf(id, baseLoaded))).toEqual(expected);
						expect(isMember(id, op.category, baseLoaded)).toBe(expected.has(op.category));
					}
					// 未修改过的归档返回原数组引用（零拷贝）。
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
