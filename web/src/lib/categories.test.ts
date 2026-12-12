import { afterEach, expect, it, vi } from 'vitest';
import { createCategory, search } from './api';
import { OFFLINE_HEADER } from '../service-worker/routes';
import { loadLibraryCounts } from './load';

afterEach(() => vi.unstubAllGlobals());

it('does not mistake a cached search with a revision for a fresh response', async () => {
	const send = vi.fn().mockResolvedValue(Response.json(
		{ items: [], reading_revision: 123 }, { headers: { [OFFLINE_HEADER]: '1' } }
	));
	await expect(search(send, { q: '', sort: 'date' })).resolves.toMatchObject({ offline: true, reading_revision: 123 });
});

it.each([0, 13])('loads the new count (%i) together with categories', async (new_count) => {
	const send = vi.fn().mockResolvedValue(Response.json({ categories: [], new_count }));
	await expect(loadLibraryCounts(send)).resolves.toEqual({ categories: [], newCount: new_count });
	expect(send.mock.calls).toEqual([['/api/categories', undefined]]);
});

it('only uses a separate new search for old or unavailable category data', async () => {
	const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
	try {
		for (const unavailable of [false, true]) {
			const send = vi.fn()
				.mockResolvedValueOnce(Response.json({ categories: [] }, { status: unavailable ? 503 : 200 }))
				.mockResolvedValueOnce(Response.json({ total: 9 }));
			await expect(loadLibraryCounts(send)).resolves.toEqual({
				categories: unavailable ? null : [], newCount: 9
			});
			expect(send.mock.calls[1][0]).toBe('/api/search?q=&sort=title&filter=new&limit=1');
		}
	} finally {
		warn.mockRestore();
	}
});

it('creates a pinned query shelf without changing the static category request', async () => {
	const send = vi.fn().mockImplementation(() => Promise.resolve(Response.json({ id: 7 }, { status: 201 })));
	vi.stubGlobal('fetch', send);
	await expect(createCategory('新书架', 'pages:>20,read:0', true)).resolves.toEqual({ id: 7 });
	await createCategory('静态分类');
	expect(send.mock.calls.map(([url, request]) => [url, request.method, JSON.parse(request.body)])).toEqual([
		['/api/categories', 'POST', { name: '新书架', search: 'pages:>20,read:0', pinned: true }],
		['/api/categories', 'POST', { name: '静态分类', search: '' }]
	]);
});

it('returns the category API error for the naming form', async () => {
	vi.stubGlobal('fetch', vi.fn().mockResolvedValue(Response.json({ error: '搜索语句无效' }, { status: 400 })));
	await expect(createCategory('书架', 'pages:!=2')).rejects.toMatchObject({
		status: 400, message: '搜索语句无效'
	});
});
