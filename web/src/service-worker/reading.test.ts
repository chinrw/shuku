import { afterEach, expect, it, vi } from 'vitest';
import { forAllAsync } from '../lib/prop.test-util';
import { OFFLINE_HEADER } from './routes';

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

async function setup(stores = new Map<string, Map<string, Response>>()) {
	vi.resetModules();
	worker.addEventListener.mockClear();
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
				put: async (key: string | Request, response: Response) => {
					const url = typeof key === 'string' ? key : key.url;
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
	/** 分离暴露 respondWith 与 waitUntil，避免 waitUntil 掩盖 respondWith 提前返回的竞态。 */
	function dispatch(url: string, method = 'GET', mode = 'cors') {
		let result: Promise<Response> | undefined;
		const pending: Promise<void>[] = [];
		handle({
			request: { url, method, mode },
			respondWith: (response: Promise<Response>) => { result = response; },
			waitUntil: (work: Promise<void>) => pending.push(work)
		});
		if (!result) return undefined;
		const response = result;
		const settled = response.then(async (res) => {
			await Promise.all(pending);
			return res;
		});
		return { response, settled };
	}
	function request(url: string, method = 'GET', mode = 'cors') {
		return dispatch(url, method, mode)?.settled;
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
	return { dispatch, request, network, detail, stores, hooks, sendForget };
}

it('caches both cold and warm responses even when respondWith consumes the body immediately', async () => {
	const { dispatch, request, network, detail } = await setup();
	for (const suffix of ['', '/pages', '/pages/0?v=a', '/thumbnail?v=a']) {
		const url = detail + suffix;
		const body = { id: 7, page_count: 1, progress: null, url };
		network.mockResolvedValueOnce(basic(body));
		const live = dispatch(url)!;
		// 浏览器不会等 waitUntil 完成才接手网络响应流。
		expect(await (await live.response).json()).toEqual(body);
		await live.settled;
		expect(await (await request(url))!.json()).toEqual(body);
	}
});

it('caches verified upscaled pages separately by full query URL and never caches no-store fallbacks', async () => {
	const { request, network, detail, stores } = await setup();
	const normalUrl = detail + '/pages/0?v=abc';
	const upscaledUrl = detail + '/pages/0?v=abc&upscale=1';
	const pageResponse = (payload: Uint8Array<ArrayBuffer>, headers: Record<string, string>) => {
		const res = new Response(payload, {
			status: 200,
			headers: { 'content-length': String(payload.byteLength), ...headers }
		});
		Object.defineProperty(res, 'type', { value: 'basic' });
		return res;
	};

	// 服务端超分降级回退携带 Cache-Control: no-store：正常返给阅读器，但绝不写入 pages-v1。
	const fallbackBytes = new Uint8Array([1, 2, 3, 4]);
	network.mockResolvedValueOnce(
		pageResponse(fallbackBytes, { 'cache-control': 'no-store', 'x-shuku-upscaled': 'fallback' })
	);
	const fallbackRes = await request(upscaledUrl);
	expect(fallbackRes?.status).toBe(200);
	expect(new Uint8Array(await fallbackRes!.arrayBuffer())).toEqual(fallbackBytes);
	expect(stores.get('pages-v1')?.has(upscaledUrl) ?? false).toBe(false);

	// 带 private, no-store 也绝不缓存。
	network.mockResolvedValueOnce(
		pageResponse(fallbackBytes, { 'cache-control': 'private, no-store', 'x-shuku-upscaled': 'fallback' })
	);
	await request(upscaledUrl);
	expect(stores.get('pages-v1')?.has(upscaledUrl) ?? false).toBe(false);

	// 后续成功返回带 immutable 的超分结果时按完整地址缓存，并与普通页缓存键完全隔离。
	const normalBytes = new Uint8Array([10, 11]);
	const upscaledBytes = new Uint8Array([20, 21, 22, 23, 24]);
	network.mockResolvedValueOnce(
		pageResponse(normalBytes, { 'cache-control': 'private, max-age=31536000, immutable' })
	);
	network.mockResolvedValueOnce(
		pageResponse(upscaledBytes, { 'cache-control': 'private, max-age=31536000, immutable', 'x-shuku-upscaled': '1' })
	);
	await request(normalUrl);
	await request(upscaledUrl);
	expect(stores.get('pages-v1')?.has(normalUrl)).toBe(true);
	expect(stores.get('pages-v1')?.has(upscaledUrl)).toBe(true);

	// 离线状态下各自命中对应缓存，绝不串图。
	expect(new Uint8Array(await (await request(normalUrl))!.arrayBuffer())).toEqual(normalBytes);
	expect(new Uint8Array(await (await request(upscaledUrl))!.arrayBuffer())).toEqual(upscaledBytes);
});

it('never caches skipped or unverified ?upscale=1 responses even when Cache-Control is immutable', async () => {
	const { request, network, detail, stores } = await setup();
	const normalUrl = detail + '/pages/1?v=rev1';
	const upscaledUrl = detail + '/pages/1?v=rev1&upscale=1';
	const pageResponse = (payload: Uint8Array<ArrayBuffer>, headers: Record<string, string>) => {
		const res = new Response(payload, {
			status: 200,
			headers: { 'content-length': String(payload.byteLength), ...headers }
		});
		Object.defineProperty(res, 'type', { value: 'basic' });
		return res;
	};

	const rawBytes = new Uint8Array([9, 8, 7, 6]);
	// 服务端跳过超分（如动图、超过 max_edge 或超分器未启用）仍带 immutable，但绝不能写入 ?upscale=1 缓存槽。
	network.mockResolvedValueOnce(
		pageResponse(rawBytes, {
			'cache-control': 'private, max-age=31536000, immutable',
			'x-shuku-upscaled': 'skipped'
		})
	);
	const skippedRes = await request(upscaledUrl);
	expect(skippedRes?.status).toBe(200);
	expect(new Uint8Array(await skippedRes!.arrayBuffer())).toEqual(rawBytes);
	expect(stores.get('pages-v1')?.has(upscaledUrl) ?? false).toBe(false);

	// 缺少 x-shuku-upscaled: 1 的 ?upscale=1 响应也不得污染超分缓存键。
	network.mockResolvedValueOnce(
		pageResponse(rawBytes, { 'cache-control': 'private, max-age=31536000, immutable' })
	);
	await request(upscaledUrl);
	expect(stores.get('pages-v1')?.has(upscaledUrl) ?? false).toBe(false);

	// 普通 ?v= 原图缓存完全不受影响。
	network.mockResolvedValueOnce(
		pageResponse(rawBytes, { 'cache-control': 'private, max-age=31536000, immutable' })
	);
	await request(normalUrl);
	expect(stores.get('pages-v1')?.has(normalUrl)).toBe(true);
	expect(new Uint8Array(await (await request(normalUrl))!.arrayBuffer())).toEqual(rawBytes);

	// 随后真正返回 x-shuku-upscaled: 1 时正常缓存并可离线命中。
	const upscaledBytes = new Uint8Array([42, 43, 44, 45, 46]);
	network.mockResolvedValueOnce(
		pageResponse(upscaledBytes, {
			'cache-control': 'private, max-age=31536000, immutable',
			'x-shuku-upscaled': '1'
		})
	);
	await request(upscaledUrl);
	expect(stores.get('pages-v1')?.has(upscaledUrl)).toBe(true);
	expect(new Uint8Array(await (await request(upscaledUrl))!.arrayBuffer())).toEqual(upscaledBytes);
});

it('property: overlapping GETs cannot roll back a page list; 404/410 wins until a new read starts', async () => {
	await forAllAsync(
		'sw-get-order',
		(rng) => ({
			order: rng.shuffle([0, 1, 2]),
			gone: rng.pick([-1, -1, 0, 1, 2]),
			status: rng.pick([404, 410]),
			suffix: rng.pick(['/pages', '', '/similar'])
		}),
		async ({ order, gone, status, suffix }) => {
			const { request, network, detail } = await setup();
			const url = detail + suffix;
			const gates = order.map(() => Promise.withResolvers<Response>());
			const reads = gates.map(({ promise }) => {
				network.mockReturnValueOnce(promise);
				return request(url);
			});
			for (const i of order) {
				gates[i].resolve(i === gone ? new Response(null, { status }) : basic({ version: i }));
				await reads[i];
			}
			if (gone === -1) {
				expect(await (await request(url))!.json()).toEqual({ version: 2 });
			} else {
				await expect(request(url)).rejects.toThrow('offline');
				network.mockResolvedValueOnce(basic({ version: 3 }));
				await request(url);
				expect(await (await request(url))!.json()).toEqual({ version: 3 });
			}
		},
		{ runs: 40 }
	);
});

it.each([false, true])('keeps the newer same-version position when overlapping GETs settle in reverse: %s', async (reverse) => {
	const { request, network, detail } = await setup();
	const latest = { page: 6, client_time: 200, finished: false };
	const earlier = { page: 2, client_time: 100, finished: false };
	const book = { id: 7, page_count: 10, cover_url: '/cover?v=a', title: '新标题', progress: earlier };
	const gates = [Promise.withResolvers<Response>(), Promise.withResolvers<Response>()];
	const reads = gates.map((gate) => {
		network.mockReturnValueOnce(gate.promise);
		return request(detail);
	});
	for (const i of reverse ? [1, 0] : [0, 1]) {
		gates[i].resolve(basic(i === 0 ? { ...book, title: '旧标题', progress: latest } : book));
		await reads[i];
	}
	expect(await (await request(detail))!.json()).toEqual({ ...book, progress: latest });
	const changed = { ...book, cover_url: '/cover?v=b' };
	network.mockResolvedValueOnce(basic(changed));
	await request(detail);
	expect(await (await request(detail))!.json()).toEqual(changed);
});

it('clearing progress breaks ties with all previously outstanding reads, even after reading again', async () => {
	const { request, network, detail } = await setup();
	const slow = Promise.withResolvers<Response>();
	network.mockReturnValueOnce(slow.promise);
	const old = request(detail);
	const book = { id: 7, page_count: 10, cover_url: '/cover?v=a' };
	network.mockResolvedValueOnce(basic({ ...book, progress: null }));
	await request(detail);
	const restarted = { page: 1, client_time: 100, finished: false };
	network.mockResolvedValueOnce(basic({ progress: restarted }));
	await request(detail + '/progress', 'PUT');
	slow.resolve(basic({ ...book, progress: { page: 8, client_time: 200, finished: false } }));
	await old;
	expect((await (await request(detail))!.json()).progress).toEqual(restarted);
});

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

it('SW-2a & P1#2: logout and concurrent 401 block respondWith until purge completes, and message acks ok/failed', async () => {
	const { dispatch, request, network, detail, stores, hooks, sendForget } = await setup();
	const pageUrl = worker.location.origin + '/api/archives/7/pages/0?v=abc';
	const pageBytes = () => {
		const res = new Response(new Uint8Array(16), { headers: { 'content-length': '16' } });
		Object.defineProperty(res, 'type', { value: 'basic' });
		return res;
	};
	network.mockResolvedValueOnce(pageBytes());
	await request(pageUrl);
	expect(stores.get('pages-v1')?.has(pageUrl)).toBe(true);

	// 另一张大图写入阻塞在队列里时触发 logout：直接观察 respondWith，必须等清完才返回 204。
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
	const loggingOut = dispatch(worker.location.origin + '/api/auth/session', 'DELETE')!;
	let logoutResponded = false;
	void loggingOut.response.then(() => { logoutResponded = true; });
	await new Promise((r) => setTimeout(r, 10));
	expect(logoutResponded).toBe(false);

	putGate.resolve();
	await Promise.all([inflightPage, loggingOut.settled]);
	expect(logoutResponded).toBe(true);
	expect(stores.get('pages-v1')?.size ?? 0).toBe(0);

	// 登出后再请求旧图片必须穿透到网络（返回 offline），绝不命中旧缓存。
	await expect(request(pageUrl)).rejects.toThrow('offline');

	// 离线回退响应必须带 OFFLINE_HEADER，且 401 respondWith 须等清完缓存才返回。
	hooks.onPut = undefined;
	network.mockResolvedValueOnce(basic({ id: 7, progress: { page: 1, client_time: 5, finished: false } }));
	await request(detail);
	const offlineFallback = await request(detail);
	expect(offlineFallback?.headers.get(OFFLINE_HEADER)).toBe('1');

	network.mockResolvedValueOnce(new Response(null, { status: 401 }));
	expect((await dispatch(detail)!.response).status).toBe(401);
	expect(stores.get('api-v1')?.size ?? 0).toBe(0);

	// message('forget') 成功回 { ok: true }，失败回 { ok: false }。
	const ackOk = vi.fn();
	await sendForget({ postMessage: ackOk });
	expect(ackOk).toHaveBeenCalledWith({ ok: true });

	hooks.onDelete = async () => { throw new Error('disk-error'); };
	const ackFail = vi.fn();
	await sendForget({ postMessage: ackFail });
	expect(ackFail).toHaveBeenCalledWith({ ok: false });

	// 同代并发两个 401（R1 与 R2）：直接观察 R2 的 respondWith，在清盘完成前绝不返回 401。
	hooks.onDelete = undefined;
	network.mockResolvedValueOnce(basic({ id: 7, progress: { page: 1, client_time: 6, finished: false } }));
	await request(detail);
	const deleteGate = Promise.withResolvers<void>();
	hooks.onDelete = async (name) => {
		if (name === 'api-v1') await deleteGate.promise;
	};
	const r1Net = Promise.withResolvers<Response>();
	const r2Net = Promise.withResolvers<Response>();
	network.mockReturnValueOnce(r1Net.promise).mockReturnValueOnce(r2Net.promise);
	const r1 = dispatch(detail)!;
	const r2 = dispatch(worker.location.origin + '/api/recent')!;
	r1Net.resolve(new Response(null, { status: 401 }));
	r2Net.resolve(new Response(null, { status: 401 }));
	let r2Responded = false;
	void r2.response.then(() => { r2Responded = true; });
	await new Promise((r) => setTimeout(r, 10));
	expect(r2Responded).toBe(false);
	deleteGate.resolve();
	await Promise.all([r1.settled, r2.settled]);
	expect(r2Responded).toBe(true);
	expect(stores.get('api-v1')?.size ?? 0).toBe(0);
});

it('P1#7: fresh GET initiated after local PUT /finished reflects remote unmark and is not reverted by older in-flight GET', async () => {
	const { request, network, detail } = await setup();
	const marked = { page: 5, client_time: 1000, finished: true };
	const remoteCleared = { page: 5, client_time: 1000, finished: false };

	// 旧 GET 在本地 PUT /finished 完成前发起并挂起。
	const oldGetRes = Promise.withResolvers<Response>();
	network.mockReturnValueOnce(oldGetRes.promise);
	const oldGet = request(detail);

	network.mockResolvedValueOnce(basic({ progress: marked }));
	await request(detail + '/finished', 'PUT');

	// 另一设备随后在同 client_time 取消读完；本机在 PUT /finished 完成后发起新鲜 GET。
	network.mockResolvedValueOnce(basic({ id: 7, progress: remoteCleared }));
	await request(detail);
	expect((await (await request(detail))!.json()).progress).toEqual(remoteCleared);

	// 此前挂起的旧 GET（携带了本地 manual 标记）晚到后，绝不能把已更新的远端取消读完回滚为 true。
	oldGetRes.resolve(basic({ id: 7, progress: marked }));
	await oldGet;
	expect((await (await request(detail))!.json()).progress).toEqual(remoteCleared);
});

it('P1#3: slow PUT /finished response body never overwrites a fresher GET that already landed', async () => {
	const { dispatch, request, network, detail } = await setup();
	const marked = { page: 5, client_time: 1000, finished: true };
	const remoteCleared = { page: 5, client_time: 1000, finished: false };

	network.mockResolvedValueOnce(basic({ id: 7, progress: { page: 5, client_time: 1000, finished: false } }));
	await request(detail);

	// 构造仅延迟响应体流（headers 立即返回，clone().json() 挂起）的 PUT /finished 响应。
	const bodyGate = Promise.withResolvers<void>();
	const delayedBodyRes = basic({ progress: marked });
	const origClone = delayedBodyRes.clone.bind(delayedBodyRes);
	delayedBodyRes.clone = () => {
		const cloned = origClone();
		const origJson = cloned.json.bind(cloned);
		cloned.json = async () => {
			await bodyGate.promise;
			return origJson();
		};
		return cloned;
	};
	network.mockResolvedValueOnce(delayedBodyRes);
	const slowManual = dispatch(detail + '/finished', 'PUT')!;
	// 等 fetch 返回响应头并登记写入，但响应体仍阻塞在 bodyGate。
	await Promise.resolve();
	await Promise.resolve();

	// 此时发起的新鲜 GET 从服务端拿到他端取消读完的结果并先落盘。
	network.mockResolvedValueOnce(basic({ id: 7, progress: remoteCleared }));
	await request(detail);
	expect((await (await request(detail))!.json()).progress).toEqual(remoteCleared);

	// 放行迟到的 PUT /finished 响应体：不得将已落盘的新鲜详情回滚为 finished: true。
	bodyGate.resolve();
	await slowManual.settled;
	expect((await (await request(detail))!.json()).progress).toEqual(remoteCleared);
});

it('P1#2: cache purge errors never swallow 204/401 responses, block stale hits, and retry cleanup later', async () => {
	const { dispatch, request, network, detail, stores, hooks } = await setup();
	const pageUrl = worker.location.origin + '/api/archives/7/pages/0?v=abc';
	const pageBytes = () => {
		const res = new Response(new Uint8Array(16), { headers: { 'content-length': '16' } });
		Object.defineProperty(res, 'type', { value: 'basic' });
		return res;
	};
	network.mockResolvedValueOnce(basic({ id: 7, progress: { page: 1, client_time: 10, finished: false } }));
	await request(detail);
	network.mockResolvedValueOnce(pageBytes());
	await request(pageUrl);
	expect(stores.get('api-v1')?.has(detail)).toBe(true);
	expect(stores.get('pages-v1')?.has(pageUrl)).toBe(true);

	// 模拟 Cache Storage 删除持续抛错：logout 仍必须把服务端 204 正常返给页面。
	hooks.onDelete = async () => { throw new Error('disk-io-error'); };
	network.mockResolvedValueOnce(new Response(null, { status: 204 }));
	const logoutRes = await dispatch(worker.location.origin + '/api/auth/session', 'DELETE')!.response;
	expect(logoutRes.status).toBe(204);

	// 清理失败期间即使旧缓存仍在盘上，离线回退和 cacheFirst 也绝不命中旧会话数据。
	await expect(request(detail)).rejects.toThrow('offline');
	await expect(request(pageUrl)).rejects.toThrow('offline');

	// 同理，收到 401 且清理抛错时，仍必须把 401 返回页面并继续屏蔽旧缓存。
	network.mockResolvedValueOnce(new Response(null, { status: 401 }));
	const deniedRes = await dispatch(detail)!.response;
	expect(deniedRes.status).toBe(401);
	await expect(request(detail)).rejects.toThrow('offline');

	// 存储恢复正常后，下次请求自动重试清盘并彻底删除旧缓存。
	hooks.onDelete = undefined;
	await expect(request(detail)).rejects.toThrow('offline');
	expect(stores.get('api-v1')?.size ?? 0).toBe(0);
	expect(stores.get('pages-v1')?.size ?? 0).toBe(0);
	expect(stores.has('shuku-purge-pending')).toBe(false);
});

it('R3-P1#1: persisted purge-pending marker survives SW idle restart, blocks stale offline hits, and auto-recovers when storage works', async () => {
	const first = await setup();
	const pageUrl = worker.location.origin + '/api/archives/7/pages/0?v=abc';
	const pageBytes = () => {
		const res = new Response(new Uint8Array(16), { headers: { 'content-length': '16' } });
		Object.defineProperty(res, 'type', { value: 'basic' });
		return res;
	};
	first.network.mockResolvedValueOnce(
		basic({ id: 7, page_count: 10, progress: { page: 2, client_time: 100, finished: false } })
	);
	await first.request(first.detail);
	first.network.mockResolvedValueOnce(pageBytes());
	await first.request(pageUrl);
	expect(first.stores.get('api-v1')?.has(first.detail)).toBe(true);
	expect(first.stores.get('pages-v1')?.has(pageUrl)).toBe(true);

	// 登出清盘遭遇磁盘 I/O 错误：返回 204，持久化 shuku-purge-pending 标记且旧缓存暂留盘上。
	first.hooks.onDelete = async () => { throw new Error('disk-io-error'); };
	first.network.mockResolvedValueOnce(new Response(null, { status: 204 }));
	const logoutRes = await first.dispatch(worker.location.origin + '/api/auth/session', 'DELETE')!.response;
	expect(logoutRes.status).toBe(204);
	expect(first.stores.has('shuku-purge-pending')).toBe(true);
	expect(first.stores.get('api-v1')?.has(first.detail)).toBe(true);

	// 模拟 SW 空闲重启：重新加载全新模块状态，沿用同一份持久化 Cache Storage。
	const restarted = await setup(first.stores);
	restarted.hooks.onDelete = async () => { throw new Error('disk-io-error'); };

	// 重启后存储仍异常：必须根据持久化标记继续屏蔽旧缓存，绝不命中旧会话的详情或页面。
	await expect(restarted.request(restarted.detail)).rejects.toThrow('offline');
	await expect(restarted.request(pageUrl)).rejects.toThrow('offline');
	expect(restarted.stores.has('shuku-purge-pending')).toBe(true);

	// 存储恢复后自动重试清盘并删除标记；旧缓存清干净后，新会话在线拉取恢复正常缓存。
	restarted.hooks.onDelete = undefined;
	await expect(restarted.request(restarted.detail)).rejects.toThrow('offline');
	expect(restarted.stores.get('api-v1')?.size ?? 0).toBe(0);
	expect(restarted.stores.get('pages-v1')?.size ?? 0).toBe(0);
	expect(restarted.stores.has('shuku-purge-pending')).toBe(false);

	restarted.network.mockResolvedValueOnce(
		basic({ id: 7, page_count: 10, progress: { page: 0, client_time: 200, finished: false } })
	);
	await restarted.request(restarted.detail);
	expect(await (await restarted.request(restarted.detail))!.json()).toEqual({
		id: 7,
		page_count: 10,
		progress: { page: 0, client_time: 200, finished: false }
	});
});

it('R3-P1#3: delayed PUT /finished never restores old page onto a 0-page rescanned or progress-cleared archive', async () => {
	const { dispatch, request, network, detail } = await setup();
	const delayBody = (body: unknown) => {
		const gate = Promise.withResolvers<void>();
		const res = basic(body);
		const origClone = res.clone.bind(res);
		res.clone = () => {
			const cloned = origClone();
			const origJson = cloned.json.bind(cloned);
			cloned.json = async () => {
				await gate.promise;
				return origJson();
			};
			return cloned;
		};
		return { res, gate };
	};

	// 场景 A：重扫变 0 页清空进度，新 GET 先落盘，迟到的旧 PUT /finished 响应体绝不写回旧页码。
	network.mockResolvedValueOnce(
		basic({ id: 7, page_count: 10, progress: { page: 5, client_time: 1000, finished: false } })
	);
	await request(detail);

	const slowA = delayBody({ progress: { page: 5, client_time: 1000, finished: true } });
	network.mockResolvedValueOnce(slowA.res);
	const putA = dispatch(detail + '/finished', 'PUT')!;
	await Promise.resolve();
	await Promise.resolve();

	network.mockResolvedValueOnce(basic({ id: 7, page_count: 0, progress: null }));
	await request(detail);
	expect(await (await request(detail))!.json()).toEqual({ id: 7, page_count: 0, progress: null });

	slowA.gate.resolve();
	await putA.settled;
	expect(await (await request(detail))!.json()).toEqual({ id: 7, page_count: 0, progress: null });

	// 场景 B：0 页清进度后文件补回页数（page_count 恢复为 10 但 progress 仍为 null），旧 PUT 迟到亦不得复活进度。
	const detail2 = worker.location.origin + '/api/archives/8';
	network.mockResolvedValueOnce(
		basic({ id: 8, page_count: 10, progress: { page: 3, client_time: 2000, finished: false } })
	);
	await request(detail2);

	const slowB = delayBody({ progress: { page: 3, client_time: 2000, finished: true } });
	network.mockResolvedValueOnce(slowB.res);
	const putB = dispatch(detail2 + '/finished', 'PUT')!;
	await Promise.resolve();
	await Promise.resolve();

	network.mockResolvedValueOnce(basic({ id: 8, page_count: 0, progress: null }));
	await request(detail2);
	network.mockResolvedValueOnce(basic({ id: 8, page_count: 10, progress: null }));
	await request(detail2);
	expect(await (await request(detail2))!.json()).toEqual({ id: 8, page_count: 10, progress: null });

	slowB.gate.resolve();
	await putB.settled;
	expect(await (await request(detail2))!.json()).toEqual({ id: 8, page_count: 10, progress: null });

	// 场景 C：客户端没看到中途的 0 页重扫，新详情已恢复 3 页，但旧页码已无效。
	const detail3 = worker.location.origin + '/api/archives/9';
	const old = { page: 8, client_time: 3000, finished: false };
	network.mockResolvedValueOnce(basic({ id: 9, page_count: 10, progress: old }));
	await request(detail3);
	const delayed = Promise.withResolvers<Response>();
	network.mockReturnValueOnce(delayed.promise);
	const putC = request(detail3 + '/progress', 'PUT');
	const fresh = { id: 9, page_count: 3, progress: null };
	network.mockResolvedValueOnce(basic(fresh));
	await request(detail3);
	expect(await (await request(detail3))!.json()).toEqual(fresh);
	delayed.resolve(basic({ accepted: true, progress: old }));
	await putC;
	expect(await (await request(detail3))!.json()).toEqual(fresh);
});

it('property: truly concurrent out-of-order interleavings preserve SW-2 purge, SW-3/P1#7 monotonicity, and SW-5 no-resurrection', async () => {
	await forAllAsync(
		'sw-interleaving',
		(rng) => ({
			preCached: rng.bool(0.5),
			raceOrder: rng.shuffle([0, 1, 2] as const),
			getHasRemoteState: rng.bool(0.5),
			tailSteps: rng.array(1, 5, (r) =>
				r.pick(['get', 'progress', 'finished', 'gone', 'logout'] as const)
			)
		}),
		async ({ preCached, raceOrder, getHasRemoteState, tailSteps }) => {
			const { request, network, detail, stores } = await setup();
			const baseTime = 1000;
			if (preCached) {
				network.mockResolvedValueOnce(
					basic({ id: 7, progress: { page: 0, client_time: baseTime, finished: false } })
				);
				await request(detail);
			}

			// 并发乱序阶段：同时发出 GET、PUT /progress(t=1000, false)、PUT /finished(t=1000, true)，
			// 按 raceOrder 随机乱序返回网络响应。
			const p1 = { page: 4, client_time: baseTime, finished: false };
			const m1 = { page: 4, client_time: baseTime, finished: true };
			const resolvers = [
				Promise.withResolvers<Response>(),
				Promise.withResolvers<Response>(),
				Promise.withResolvers<Response>()
			];
			network
				.mockReturnValueOnce(resolvers[0].promise)
				.mockReturnValueOnce(resolvers[1].promise)
				.mockReturnValueOnce(resolvers[2].promise);
			const reqs = [
				request(detail),
				request(detail + '/progress', 'PUT'),
				request(detail + '/finished', 'PUT')
			];
			const responses = [
				basic({ id: 7, progress: getHasRemoteState ? m1 : p1 }),
				basic({ accepted: true, progress: p1 }),
				basic({ progress: m1 })
			];
			for (const idx of raceOrder) {
				resolvers[idx].resolve(responses[idx]);
				await Promise.resolve();
			}
			await Promise.all(reqs);

			// 无论响应以何种乱序抵达，缓存必存在且 finished 必保持为 true（P1 绝不覆写 M1）。
			expect(stores.get('api-v1')?.has(detail)).toBe(true);
			const afterRace = await (await request(detail))!.json();
			expect(afterRace.progress).toEqual(m1);

			// 后续随机序列：严格跟踪缓存存活状态，非空转断言。
			let maxTime = baseTime;
			let latestManual: { page: number; client_time: number; finished: boolean } | null = m1;
			let shouldBeCached = true;
			for (let i = 0; i < tailSteps.length; i++) {
				const step = tailSteps[i];
				if (step === 'logout') {
					network.mockResolvedValueOnce(new Response(null, { status: 204 }));
					await request(worker.location.origin + '/api/auth/session', 'DELETE');
					expect(stores.get('api-v1')?.size ?? 0).toBe(0);
					shouldBeCached = false;
					latestManual = null;
					maxTime = 0;
				} else if (step === 'gone') {
					const staleGet = Promise.withResolvers<Response>();
					network.mockReturnValueOnce(staleGet.promise);
					const slow = request(detail);
					network.mockResolvedValueOnce(new Response(null, { status: 404 }));
					await request(detail);
					staleGet.resolve(basic({ id: 7, progress: { page: 1, client_time: baseTime + 50, finished: true } }));
					await slow;
					await expect(request(detail)).rejects.toThrow('offline');
					expect(stores.get('api-v1')?.has(detail) ?? false).toBe(false);
					shouldBeCached = false;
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
					const fresh = { page: 1, client_time: t, finished: i % 2 === 1 };
					network.mockResolvedValueOnce(basic({ id: 7, progress: fresh }));
					await request(detail);
					shouldBeCached = true;
					latestManual = fresh;
					maxTime = t;
				}
			}
			expect(stores.get('api-v1')?.has(detail) ?? false).toBe(shouldBeCached);
			if (shouldBeCached) {
				const cached = await (await request(detail))!.json();
				expect(cached.progress.client_time).toBeGreaterThanOrEqual(maxTime);
				if (latestManual && cached.progress.client_time === latestManual.client_time) {
					expect(cached.progress.finished).toBe(latestManual.finished);
				}
			}
		},
		{ runs: 40 }
	);
});
