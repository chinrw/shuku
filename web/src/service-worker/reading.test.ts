import { afterEach, expect, it, vi } from 'vitest';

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
	const entries = new Map<string, Response>();
	const apiCache = {
		keys: async () => [...entries.keys()].map((url) => new Request(url)),
		put: async (url: string, response: Response) => entries.set(url, response),
		match: async (key: Request | string) => entries.get(typeof key === 'string' ? key : key.url)?.clone(),
		delete: async (url: string) => entries.delete(url)
	};
	vi.stubGlobal('caches', { open: async () => apiCache });
	const network = vi.fn().mockRejectedValue(new TypeError('offline'));
	vi.stubGlobal('fetch', network);
	await import('./index');
	const handle = worker.addEventListener.mock.calls.find(([name]) => name === 'fetch')![1];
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
	return { request, network, detail };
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
