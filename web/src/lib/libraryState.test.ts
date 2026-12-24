import { afterEach, expect, it, vi } from 'vitest';
import { load } from '../routes/+page';
import type { Category } from './api';
import { refreshCategories, toggleMember } from './categoryActions';
import { clearLibraryCache, getLibraryShell, updateCachedCategories } from './libraryCache';
import { forgetMembers, membersOf, pending } from './membership.svelte';
import { forAllAsync } from './prop.test-util';
import { savedTagStore } from './savedTags.svelte';
import { settings } from './settings.svelte';

afterEach(() => {
	settings().groupSeries = true;
	settings().groupEditions = true;
	settings().ungroupForBatch = false;
	clearLibraryCache();
	forgetMembers();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

function shelves(count: number): Category[] {
	return [{ id: 1, name: '收藏', pinned: true, dynamic: false, count, bookmark: true, duplicates: false }];
}

function page(id: number, search: Promise<Response>) {
	const fetch = async (url: string) => {
		if (url === '/api/categories') return Response.json({ categories: shelves(id), new_count: id });
		if (url === '/api/saved-tags') return Response.json({ tags: [`artist:${id}`] });
		if (url === '/api/info') return Response.json({ name: `书库${id}` });
		return search;
	};
	return load({ fetch, url: new URL(`http://shuku.local/?q=${id}`) } as Parameters<typeof load>[0]);
}

it('uses one search per page and only loads the shell and recent reads on entry', async () => {
	const requests: string[] = [];
	const fetch = async (path: string) => {
		const route = path.split('?')[0];
		requests.push(route);
		switch (route) {
			case '/api/categories': return Response.json({ categories: [], new_count: 0 });
			case '/api/saved-tags': return Response.json({ tags: [] });
			case '/api/info': return Response.json({ name: '书库' });
			case '/api/recent': return Response.json({ items: [] });
			case '/api/search': return Response.json({ items: [], total: 300 });
			default: throw new Error(path);
		}
	};
	const visit = (path: string) =>
		load({ fetch, url: new URL(path, 'http://shuku.local') } as Parameters<typeof load>[0]);

	// 新书数为零也是有效统计，不应再发一次全库筛选。
	await expect(visit('/')).resolves.toMatchObject({ newCount: 0 });
	expect(requests.filter((r) => r === '/api/search')).toHaveLength(1);
	expect(requests.filter((r) => r === '/api/recent')).toHaveLength(1);
	requests.length = 0;
	await expect(visit('/?p=2')).resolves.toMatchObject({ page: 2, newCount: 0 });
	expect(requests).toEqual(['/api/search']);
});

it('follows groupSeries for both /api/search and /api/recent requests', async () => {
	const seen: string[] = [];
	const fetch = async (path: string) => {
		seen.push(path);
		if (path === '/api/categories') return Response.json({ categories: [], new_count: 0 });
		if (path === '/api/saved-tags') return Response.json({ tags: [] });
		if (path === '/api/info') return Response.json({ name: '书库' });
		if (path.startsWith('/api/recent')) return Response.json({ items: [] });
		return Response.json({ items: [], total: 0 });
	};
	const visit = () =>
		load({ fetch, url: new URL('http://shuku.local/') } as Parameters<typeof load>[0]);

	settings().groupSeries = true;
	await expect(visit()).resolves.toMatchObject({ group: 'series', recentGroup: 'series' });
	expect(seen).toContain('/api/recent?group=series');

	seen.length = 0;
	settings().groupSeries = false;
	clearLibraryCache();
	await expect(visit()).resolves.toMatchObject({ group: null, recentGroup: null });
	expect(seen).toContain('/api/recent');
	expect(seen).not.toContain('/api/recent?group=series');
});

it('follows groupEditions and ungroupForBatch for /api/search and /api/recent', async () => {
	const seen: string[] = [];
	const fetch = async (path: string) => {
		seen.push(path);
		if (path === '/api/categories') return Response.json({ categories: [], new_count: 0 });
		if (path === '/api/saved-tags') return Response.json({ tags: [] });
		if (path === '/api/info') return Response.json({ name: '书库' });
		if (path.startsWith('/api/recent')) return Response.json({ items: [] });
		return Response.json({ items: [], total: 0 });
	};
	const visit = () =>
		load({ fetch, url: new URL('http://shuku.local/') } as Parameters<typeof load>[0]);

	settings().groupSeries = true;
	settings().groupEditions = true;
	settings().ungroupForBatch = false;
	await expect(visit()).resolves.toMatchObject({
		group: 'series',
		recentGroup: 'series',
		groupEditions: true,
		recentGroupEditions: true
	});
	expect(seen.find((p) => p.startsWith('/api/search'))).not.toContain('group_editions=false');
	expect(seen).toContain('/api/recent?group=series');

	seen.length = 0;
	settings().ungroupForBatch = true;
	clearLibraryCache();
	await expect(visit()).resolves.toMatchObject({
		group: null,
		recentGroup: 'series',
		groupEditions: false,
		recentGroupEditions: true
	});
	expect(seen.find((p) => p.startsWith('/api/search'))).toContain('group_editions=false');
	expect(seen).toContain('/api/recent?group=series');

	seen.length = 0;
	settings().groupEditions = false;
	settings().ungroupForBatch = false;
	clearLibraryCache();
	await expect(visit()).resolves.toMatchObject({
		group: 'series',
		recentGroup: 'series',
		groupEditions: false,
		recentGroupEditions: false
	});
	expect(seen.find((p) => p.startsWith('/api/search'))).toContain('group_editions=false');
	expect(seen).toContain('/api/recent?group=series&group_editions=false');
});

it('property: simultaneous loads cannot restore an older shell or saved tags', async () => {
	await forAllAsync(
		'library-response-order',
		(rng) => rng.shuffle([1, 2, 3, 4]),
		async (order) => {
			clearLibraryCache();
			const gates = order.map(() => Promise.withResolvers<Response>());
			const loads = gates.map((gate, i) => page(i + 1, gate.promise));
			for (const id of order) {
				gates[id - 1].resolve(Response.json({ items: [], total: 0 }));
				await loads[id - 1];
			}
			expect(getLibraryShell('/')?.libraryName).toBe('书库4');
			expect(savedTagStore().tags).toEqual(['artist:4']);
		},
		{ runs: 24 }
	);
});

it('keeps post-write counts when an earlier shell finishes after editing', async () => {
	const search = Promise.withResolvers<Response>();
	const loading = page(1, search.promise);
	updateCachedCategories(shelves(2));
	search.resolve(Response.json({ items: [], total: 0 }));
	await expect(loading).resolves.toMatchObject({ categories: shelves(2) });
	expect(getLibraryShell('/')?.categories).toEqual(shelves(2));
});

it.each([
	[8, 8, 8, 8],
	[8, 7, 8, 0],
	[7, 8, 8, 0],
	[8, 8, 7, 0],
	[undefined, undefined, undefined, undefined]
])('starts listening from a coherent library snapshot (%s, %s, %s)', async (search, counts, recent, expected) => {
	const fetch = async (path: string) => {
		if (path === '/api/categories') return Response.json({ categories: [], new_count: 3, reading_revision: counts });
		if (path === '/api/saved-tags') return Response.json({ tags: [] });
		if (path === '/api/info') return Response.json({ name: '书库' });
		if (path.startsWith('/api/recent')) return Response.json({ items: [], reading_revision: recent });
		return Response.json({ items: [], total: 0, reading_revision: search });
	};
	const data = await load({ fetch, url: new URL('http://shuku.local/') } as Parameters<typeof load>[0]);
	expect(data?.readingRevision).toBe(expected);
});

it('preserves saved tags from shell when search returns 400 query error', async () => {
	const tags = savedTagStore();
	tags.set([], tags.mark());
	const data = await page(7, Promise.resolve(Response.json({ error: '无效的搜索词条' }, { status: 400 })));
	expect(data).toMatchObject({ result: null, queryError: '无效的搜索词条' });
	expect(tags.tags).toEqual(['artist:7']);
});

it('ignores both shell and tag responses from a cleared load', async () => {
	const tags = savedTagStore();
	tags.set(['artist:kept'], tags.mark());
	const search = Promise.withResolvers<Response>();
	const loading = page(1, search.promise);
	clearLibraryCache();
	search.resolve(Response.json({ items: [], total: 0 }));
	await loading;
	expect(getLibraryShell('/')).toBeNull();
	expect(tags.tags).toEqual(['artist:kept']);
});

it.each([200, 503])('coalesces refreshes after a superseded GET (%i)', async (status) => {
	const first = Promise.withResolvers<Response>();
	const fetch = vi.fn()
		.mockReturnValueOnce(first.promise)
		.mockResolvedValueOnce(Response.json({ categories: shelves(3) }));
	vi.stubGlobal('fetch', fetch);
	const reads = [refreshCategories(), refreshCategories(), refreshCategories()];
	expect(fetch).toHaveBeenCalledOnce();
	first.resolve(Response.json({ categories: shelves(1) }, { status }));
	await expect(Promise.all(reads)).resolves.toEqual([shelves(3), shelves(3), shelves(3)]);
	expect(fetch).toHaveBeenCalledTimes(2);
});

it('deduplicates a pending toggle and rolls back only a failed write', async () => {
	const put = Promise.withResolvers<Response>();
	const fetch = vi.fn()
		.mockReturnValueOnce(put.promise)
		.mockResolvedValueOnce(new Response(null, { status: 204 }))
		.mockRejectedValueOnce(new Error('offline'));
	vi.stubGlobal('fetch', fetch);
	vi.spyOn(console, 'warn').mockImplementation(() => {});
	const saving = toggleMember(42, 1, []);
	expect(membersOf(42, [])).toEqual([1]);
	await toggleMember(42, 1, []);
	expect(fetch).toHaveBeenCalledOnce();
	put.resolve(Response.json({ error: '分类不存在' }, { status: 400 }));
	await expect(saving).rejects.toMatchObject({ status: 400 });
	expect(membersOf(42, [])).toEqual([]);
	await toggleMember(42, 1, []);
	expect(membersOf(42, [])).toEqual([1]);
	expect(pending.size).toBe(0);
});
