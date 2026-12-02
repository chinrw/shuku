import { afterEach, expect, it, vi } from 'vitest';
import { createCategory } from './api';

afterEach(() => vi.unstubAllGlobals());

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
