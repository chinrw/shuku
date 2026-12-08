import { afterEach, expect, it, vi } from 'vitest';
import { forAllAsync } from '../lib/prop.test-util';

const worker = vi.hoisted(() => ({
	location: { origin: 'https://shuku.test' },
	navigator: {},
	addEventListener: vi.fn()
}));
vi.mock('$app/service-worker', () => ({ self: worker }));
vi.mock('$app/manifest', () => ({ immutable: [], assets: [] }));
vi.mock('$app/env', () => ({ version: 'test' }));
afterEach(() => vi.unstubAllGlobals());

// Response.json 创建的是脚本响应；同源网络返回的 Response.type 则是 basic。
function basic(body: unknown) {
	const response = Response.json(body);
	Object.defineProperty(response, 'type', { value: 'basic' });
	return response;
}

async function setup() {
	vi.resetModules();
	worker.addEventListener.mockClear();
	const stores = new Map<string, Map<string, Response>>();
	const getStore = (name: string) => {
		let store = stores.get(name);
		if (!store) {
			store = new Map<string, Response>();
			stores.set(name, store);
		}
		return store;
	};
	const hooks: {
		onPut?: (name: string, url: string) => Promise<void> | void;
		onDelete?: (name: string) => Promise<void> | void;
	} = {};
	vi.stubGlobal('caches', {
		open: async (name: string) => {
			const entries = getStore(name);
			return {
				keys: async () => [...entries.keys()].map((url) => new Request(url)),
				put: async (url: string, response: Response) => {
					await hooks.onPut?.(name, url);
					entries.delete(url);
					entries.set(url, response);
				},
				match: async (key: Request | string) =>
					entries.get(typeof key === 'string' ? key : key.url)?.clone(),
				delete: async (key: Request | string) =>
					entries.delete(typeof key === 'string' ? key : key.url)
			};
		},
		delete: async (name: string) => {
			await hooks.onDelete?.(name);
			return stores.delete(name);
		},
		keys: async () => [...stores.keys()]
	});
	const network = vi.fn().mockRejectedValue(new TypeError('offline'));
	vi.stubGlobal('fetch', network);
	await import('./index');
	const handle = worker.addEventListener.mock.calls.find(([name]) => name === 'fetch')![1];
	const onMessage = worker.addEventListener.mock.calls.find(([name]) => name === 'message')![1];
	const detail = worker.location.origin + '/api/archives/7';
	function request(url: string, method = 'GET', mode = 'cors') {
		let result: Promise<Response> | undefined;
		const pending: Promise<void>[] = [];
		handle({
			request: { url, method, mode },
			respondWith: (response: Promise<Response>) => { result = response; },
			waitUntil: (work: Promise<void>) => pending.push(work)
		});
		return result?.then(async (response) => {
			await Promise.all(pending);
			return response;
		});
	}
	function sendForget(port?: { postMessage: (msg: unknown) => void }) {
		const pending: Promise<void>[] = [];
		onMessage({
			data: 'forget',
			ports: port ? [port] : [],
			waitUntil: (work: Promise<void>) => pending.push(work)
		});
		return Promise.all(pending);
	}
	return { request, network, detail, stores, hooks, sendForget };
}

it('reopens at the confirmed position offline and never resurrects a deleted detail or substitutes HTML for a download', async () => {
	const { request, network, detail } = await setup();
	const initial = { page: 0, client_time: 1, finished: false };
	const latest = { page: 8, client_time: 3, finished: true };
	network.mockResolvedValueOnce(basic({ id: 7, progress: initial }));
	await request(detail);
	const slow = Promise.withResolvers<Response>();
	network.mockReturnValueOnce(slow.promise);
	const reading = request(detail);
	network.mockResolvedValueOnce(basic({ accepted: true, progress: latest }));
	await request(detail + '/progress', 'PUT');
	slow.resolve(basic({ id: 7, progress: initial }));
	await reading;
	expect(await (await request(detail))!.json()).toEqual({ id: 7, progress: latest });

	// 取消标记不改变 client_time。晚到的详情和旧进度回复都不能恢复已取消的标记。
	const beforeClear = Promise.withResolvers<Response>();
	network.mockReturnValueOnce(beforeClear.promise);
	const oldDetail = request(detail);
	const cleared = { ...latest, finished: false };
	network.mockResolvedValueOnce(basic({ progress: cleared }));
	await request(detail + '/finished', 'PUT');
	beforeClear.resolve(basic({ id: 7, progress: latest }));
	await oldDetail;
	network.mockResolvedValueOnce(basic({ accepted: true, progress: latest }));
	await request(detail + '/progress', 'PUT');
	expect((await (await request(detail))!.json()).progress).toEqual(cleared);

	const beforeDelete = Promise.withResolvers<Response>();
	network.mockReturnValueOnce(beforeDelete.promise);
	const old = request(detail);
	network.mockResolvedValueOnce(new Response(null, { status: 404 }));
	expect((await request(detail))!.status).toBe(404);
	beforeDelete.resolve(basic({ id: 7, progress: cleared }));
	await old;
	await expect(request(detail)).rejects.toThrow('offline');
	expect(request(detail + '/file', 'GET', 'navigate')).toBeUndefined();
	expect(request('https://another.test/api/archives/7/progress', 'PUT')).toBeUndefined();
});

it('keeps overlapping manual marks ordered across tabs without blocking page turns or another book', async () => {
	const { request, network, detail } = await setup();
	const page = { page: 2, client_time: 1234, finished: false };
	const marked = { ...page, finished: true };
	network.mockResolvedValueOnce(basic({ id: 7, progress: page }));
	await request(detail);

	const delayed = Promise.withResolvers<Response>();
	network.mockReturnValueOnce(delayed.promise);
	const first = request(detail + '/finished', 'PUT');
	const second = request(detail + '/finished', 'PUT');
	expect(network).toHaveBeenCalledTimes(2);
	network.mockResolvedValueOnce(basic({ progress: marked }));
	await request(worker.location.origin + '/api/archives/8/finished', 'PUT');
	network.mockResolvedValueOnce(basic({ accepted: false, progress: marked }));
	await request(detail + '/progress', 'PUT');
	expect(network).toHaveBeenCalledTimes(4);

	network.mockResolvedValueOnce(basic({ progress: page }));
	delayed.resolve(basic({ progress: marked }));
	await Promise.all([first, second]);
	expect(network).toHaveBeenCalledTimes(5);
	expect((await (await request(detail))!.json()).progress).toEqual(page);
});

it('SW-3: older PUT /progress at equal client_time never overwrites newer PUT /finished even when detail is uncached', async () => {
	const { request, network, detail } = await setup();
	const p1 = { page: 5, client_time: 1000, finished: false };
	const m1 = { page: 5, client_time: 1000, finished: true };

	// 初始 api-v1 未缓存该详情；GET 在途，M1 先于较旧的 P1 抵达 SW。
	const getRes = Promise.withResolvers<Response>();
	network.mockReturnValueOnce(getRes.promise);
	const reading = request(detail);

	network.mockResolvedValueOnce(basic({ progress: m1 }));
	await request(detail + '/finished', 'PUT');

	network.mockResolvedValueOnce(basic({ accepted: true, progress: p1 }));
	await request(detail + '/progress', 'PUT');

	// 即使 GET 从数据库读到最新的 m1（或旧的 p1），最终缓存必须保留 finished: true。
	getRes.resolve(basic({ id: 7, progress: m1 }));
	await reading;
	expect((await (await request(detail))!.json()).progress).toEqual(m1);

	// 场景 B：未缓存详情且无本地 M1，GET 已拿到远端标读完的 m1，并发的旧 P1 也不得将其回退为 false。
	const detail2 = worker.location.origin + '/api/archives/9';
	const getRes2 = Promise.withResolvers<Response>();
	network.mockReturnValueOnce(getRes2.promise);
	const reading2 = request(detail2);
	network.mockResolvedValueOnce(basic({ accepted: true, progress: p1 }));
	await request(detail2 + '/progress', 'PUT');
	getRes2.resolve(basic({ id: 9, progress: m1 }));
	await reading2;
	expect((await (await request(detail2))!.json()).progress).toEqual(m1);
});

it('SW-2a: logout and 401 wait for cache purge before returning, and message port acknowledges completion', async () => {
	const { request, network, detail, stores, hooks, sendForget } = await setup();
	const pageUrl = worker.location.origin + '/api/archives/7/pages/0?v=abc';
	const pageBytes = () => {
		const res = new Response(new Uint8Array(16), { headers: { 'content-length': '16' } });
		Object.defineProperty(res, 'type', { value: 'basic' });
		return res;
	};
	network.mockResolvedValueOnce(pageBytes());
	await request(pageUrl);
	expect(stores.get('pages-v1')?.has(pageUrl)).toBe(true);

	// 另一张大图写入阻塞在队列里时触发 logout：logout 必须等缓存清完才返回 204，
	// 返回后紧接着的 cacheFirst 绝不能命中旧缓存。
	const putStarted = Promise.withResolvers<void>();
	const putGate = Promise.withResolvers<void>();
	hooks.onPut = async (name, url) => {
		if (name === 'pages-v1' && url.includes('/pages/1')) {
			putStarted.resolve();
			await putGate.promise;
		}
	};
	const page1 = worker.location.origin + '/api/archives/7/pages/1?v=abc';
	network.mockResolvedValueOnce(pageBytes());
	const inflightPage = request(page1);
	await putStarted.promise;

	network.mockResolvedValueOnce(new Response(null, { status: 204 }));
	const loggingOut = request(worker.location.origin + '/api/auth/session', 'DELETE');
	// 在 putGate 未放行前，logout 不得提前返回 204。
	let logoutResolved = false;
	void loggingOut!.then(() => { logoutResolved = true; });
	await new Promise((r) => setTimeout(r, 10));
	expect(logoutResolved).toBe(false);

	putGate.resolve();
	await Promise.all([inflightPage, loggingOut]);
	expect(logoutResolved).toBe(true);
	expect(stores.get('pages-v1')?.size ?? 0).toBe(0);

	// 登出后再请求旧图片必须穿透到网络（返回 offline），绝不命中旧缓存。
	await expect(request(pageUrl)).rejects.toThrow('offline');

	// 401 也必须等清完缓存才返回，且 message 通道回执 done。
	hooks.onPut = undefined;
	network.mockResolvedValueOnce(basic({ id: 7, progress: { page: 1, client_time: 5, finished: false } }));
	await request(detail);
	expect(stores.get('api-v1')?.has(detail)).toBe(true);
	network.mockResolvedValueOnce(new Response(null, { status: 401 }));
	expect((await request(detail))!.status).toBe(401);
	expect(stores.get('api-v1')?.size ?? 0).toBe(0);

	const ack = vi.fn();
	await sendForget({ postMessage: ack });
	expect(ack).toHaveBeenCalledWith('done');

	// 同代并发两个 401（R1 与 R2）：R1 触发 forget() 正在清盘时，R2 也必须等到清盘完成才返回 401。
	network.mockResolvedValueOnce(basic({ id: 7, progress: { page: 1, client_time: 6, finished: false } }));
	await request(detail);
	const deleteGate = Promise.withResolvers<void>();
	hooks.onDelete = async (name) => {
		if (name === 'api-v1') await deleteGate.promise;
	};
	const r1Net = Promise.withResolvers<Response>();
	const r2Net = Promise.withResolvers<Response>();
	network.mockReturnValueOnce(r1Net.promise).mockReturnValueOnce(r2Net.promise);
	const r1 = request(detail);
	const r2 = request(worker.location.origin + '/api/recent');
	r1Net.resolve(new Response(null, { status: 401 }));
	r2Net.resolve(new Response(null, { status: 401 }));
	let r2Done = false;
	void r2!.then(() => { r2Done = true; });
	await new Promise((r) => setTimeout(r, 10));
	expect(r2Done).toBe(false);
	deleteGate.resolve();
	await Promise.all([r1, r2]);
	expect(r2Done).toBe(true);
	expect(stores.get('api-v1')?.size ?? 0).toBe(0);
});

it('property: randomized async interleavings preserve SW-2 purge, SW-3 monotonicity, and SW-5 no-resurrection', async () => {
	await forAllAsync(
		'sw-interleaving',
		(rng) => ({
			preCached: rng.bool(0.5),
			steps: rng.array(2, 8, (r) =>
				r.pick(['get', 'progress', 'finished', 'gone', 'logout'] as const)
			),
			order: rng.int(0, 1000)
		}),
		async ({ preCached, steps }) => {
			const { request, network, detail, stores } = await setup();
			const baseTime = 1000;
			if (preCached) {
				network.mockResolvedValueOnce(
					basic({ id: 7, progress: { page: 0, client_time: baseTime, finished: false } })
				);
				await request(detail);
			}
			// 针对单次无登出/无404的并发交错，检查同时间戳下旧 progress 永不覆盖 finished。
			const hasReset = steps.includes('gone') || steps.includes('logout');
			let latestManual: { page: number; client_time: number; finished: boolean } | null = null;
			let maxTime = preCached ? baseTime : 0;
			let purged = false;
			let deleted = false;
			for (let i = 0; i < steps.length; i++) {
				const step = steps[i];
				if (step === 'logout') {
					network.mockResolvedValueOnce(new Response(null, { status: 204 }));
					await request(worker.location.origin + '/api/auth/session', 'DELETE');
					expect(stores.get('api-v1')?.size ?? 0).toBe(0);
					purged = true;
					latestManual = null;
					maxTime = 0;
					deleted = false;
				} else if (step === 'gone') {
					const staleGet = Promise.withResolvers<Response>();
					network.mockReturnValueOnce(staleGet.promise);
					const slow = request(detail);
					network.mockResolvedValueOnce(new Response(null, { status: 404 }));
					await request(detail);
					staleGet.resolve(basic({ id: 7, progress: { page: 1, client_time: baseTime + 50, finished: true } }));
					await slow;
					// 404 后早先在途 200 绝不能复活缓存条目。
					await expect(request(detail)).rejects.toThrow('offline');
					deleted = true;
					latestManual = null;
				} else if (step === 'finished') {
					const t = Math.max(maxTime, baseTime);
					const next = { page: 2, client_time: t, finished: i % 2 === 0 };
					network.mockResolvedValueOnce(basic({ progress: next }));
					await request(detail + '/finished', 'PUT');
					maxTime = t;
					latestManual = next;
				} else if (step === 'progress') {
					const t = i % 2 === 0 ? Math.max(maxTime, baseTime) : Math.max(maxTime, baseTime) + 10;
					const next = { page: 3, client_time: t, finished: false };
					network.mockResolvedValueOnce(basic({ accepted: true, progress: next }));
					await request(detail + '/progress', 'PUT');
					if (t > maxTime) {
						maxTime = t;
						latestManual = null;
					}
				} else {
					const t = Math.max(maxTime, baseTime);
					const body = { id: 7, progress: latestManual ?? { page: 1, client_time: t, finished: false } };
					network.mockResolvedValueOnce(basic(body));
					await request(detail);
					deleted = false;
					purged = false;
				}
			}
			if (!deleted && !purged && !hasReset && stores.get('api-v1')?.has(detail)) {
				const cached = await (await request(detail))!.json();
				if (latestManual && cached.progress.client_time === latestManual.client_time) {
					expect(cached.progress.finished).toBe(latestManual.finished);
				}
				expect(cached.progress.client_time).toBeGreaterThanOrEqual(maxTime);
			}
		},
		{ runs: 40 }
	);
});
