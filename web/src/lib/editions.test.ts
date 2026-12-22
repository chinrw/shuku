import { describe, expect, it, vi } from 'vitest';
import {
	createEditionGroup,
	dissolveEditionGroup,
	editionGroup,
	recent,
	search,
	updateEditionGroup,
	type ArchiveItem,
	type EditionGroupBadge,
	type EditionGroupDetail,
	type EditionMember,
	type SeriesRef
} from './api';
import {
	editionBadgeOf,
	editionReadTarget,
	formatEditionMeta,
	formatLanguage,
	memberDisplayLabel,
	postDeleteSelection
} from './editions';

function makeMember(overrides: Partial<EditionMember> & { id: number }): EditionMember {
	return {
		title: `Work #${overrides.id}`,
		label: '',
		sort_order: 0,
		is_primary: false,
		page_count: 32,
		file_size: 45 * 1024 * 1024,
		cover_url: `/api/archives/${overrides.id}/thumbnail?v=1`,
		image_revision: 0,
		missing: false,
		deletable: true,
		progress: null,
		languages: [],
		categories: [],
		source_url: null,
		...overrides
	};
}

function makeItem(overrides: Partial<ArchiveItem> = {}): ArchiveItem {
	return {
		id: 42,
		title: 'Work Primary',
		page_count: 32,
		is_new: false,
		progress: null,
		cover_url: '/api/archives/42/thumbnail?v=1',
		date_added: 1700000000,
		source_url: null,
		tags: [],
		categories: [],
		series: null,
		...overrides
	};
}

describe('editionBadgeOf & editionReadTarget', () => {
	const editionBadge: EditionGroupBadge = {
		group_id: 7,
		count: 3,
		primary_id: 42,
		resume: {
			id: 45,
			title: 'Work Alt',
			page_count: 40,
			progress: { page: 12, client_time: 1761800005000, finished: false },
			cover_url: '/api/archives/45/thumbnail?v=1'
		}
	};

	const seriesRef: SeriesRef = { id: 9, name: 'Long Series', volume: 1, volumes: 5, unit: 'volume' };

	it('returns the badge only when grouping is enabled and count > 1', () => {
		expect(editionBadgeOf(makeItem({ editions: editionBadge }), true)).toEqual(editionBadge);
		expect(editionBadgeOf(makeItem({ editions: editionBadge }), false)).toBeNull();
		expect(editionBadgeOf(makeItem({ editions: { ...editionBadge, count: 1 } }), true)).toBeNull();
		expect(editionBadgeOf(makeItem(), true)).toBeNull();
	});

	it('prefers series resume, then edition resume, then item itself', () => {
		const seriesResume = {
			id: 99,
			title: 'Vol 2',
			page_count: 180,
			progress: { page: 5, client_time: 1761800010000, finished: false },
			cover_url: '/api/archives/99/thumbnail?v=1'
		};
		const item = makeItem({ series: seriesRef, resume: seriesResume, editions: editionBadge });
		expect(editionReadTarget(item, seriesRef, editionBadge)).toEqual(seriesResume);
		expect(editionReadTarget(item, null, editionBadge)).toEqual(editionBadge.resume);
		expect(editionReadTarget(item, null, null)).toEqual(item);
		expect(editionReadTarget(item, null, { ...editionBadge, resume: null })).toEqual(item);
	});
});

describe('memberDisplayLabel & formatEditionMeta', () => {
	it('formats known languages and falls back cleanly', () => {
		expect(formatLanguage('chinese')).toBe('中文');
		expect(formatLanguage('Japanese')).toBe('日文');
		expect(formatLanguage('  english ')).toBe('英文');
		expect(formatLanguage('cantonese')).toBe('cantonese');
		expect(formatLanguage('   ')).toBe('');
	});

	it('picks explicit label, then deduplicated languages, then title, then #id', () => {
		expect(
			memberDisplayLabel(makeMember({ id: 1, label: '  中文 · 完整版  ', languages: ['chinese'] }))
		).toBe('中文 · 完整版');
		expect(
			memberDisplayLabel(makeMember({ id: 2, label: '   ', languages: ['chinese', 'Chinese', 'translated'] }))
		).toBe('中文 · 译版');
		expect(memberDisplayLabel(makeMember({ id: 3, title: 'Original Title', label: '', languages: [] }))).toBe(
			'Original Title'
		);
		expect(memberDisplayLabel(makeMember({ id: 4, title: '  ', label: '', languages: [] }))).toBe('#4');
	});

	it('formats pages, size, reading state, and missing flag', () => {
		expect(formatEditionMeta(makeMember({ id: 1, page_count: 32, file_size: 45 * 1024 * 1024 }), null)).toBe(
			'32 页 · 45.0 MiB'
		);
		expect(
			formatEditionMeta(makeMember({ id: 1, page_count: 32, file_size: 2048 }), {
				page: 11,
				client_time: 1000,
				finished: false
			})
		).toBe('32 页 · 2.00 KiB · 第 12/32 页');
		expect(
			formatEditionMeta(makeMember({ id: 1, page_count: 32, file_size: 2048 }), {
				page: 31,
				client_time: 1000,
				finished: true
			})
		).toBe('32 页 · 2.00 KiB · 已读完');
		expect(
			formatEditionMeta(makeMember({ id: 1, page_count: 32, file_size: 2048 }), {
				page: 4,
				client_time: 1000,
				finished: true
			})
		).toBe('32 页 · 2.00 KiB · 已读完 · 第 5 页');
		expect(
			formatEditionMeta(makeMember({ id: 1, page_count: 32, file_size: 0, missing: true }), null)
		).toBe('32 页 · 文件缺失');
	});
});

describe('postDeleteSelection', () => {
	const group3: EditionGroupDetail = {
		group_id: 1,
		primary_id: 10,
		created_at: 100,
		updated_at: 200,
		members: [
			makeMember({ id: 10, is_primary: true, sort_order: 0 }),
			makeMember({ id: 20, is_primary: false, sort_order: 1 }),
			makeMember({ id: 30, is_primary: false, sort_order: 2 })
		]
	};

	it('keeps currentId when deleting a sibling member', () => {
		expect(postDeleteSelection(group3, 10, 20)).toEqual({
			nextId: 10,
			dissolved: false,
			deletedCurrent: false
		});
		const group2: EditionGroupDetail = { ...group3, members: group3.members.slice(0, 2) };
		expect(postDeleteSelection(group2, 10, 20)).toEqual({
			nextId: 10,
			dissolved: true,
			deletedCurrent: false
		});
	});

	it('selects surviving primary or first non-missing member when deleting active edition', () => {
		expect(postDeleteSelection(group3, 20, 20)).toEqual({
			nextId: 10,
			dissolved: false,
			deletedCurrent: true
		});
		expect(postDeleteSelection(group3, 10, 10)).toEqual({
			nextId: 20,
			dissolved: false,
			deletedCurrent: true
		});

		const missingSibling: EditionGroupDetail = {
			...group3,
			members: [
				makeMember({ id: 10, is_primary: true }),
				makeMember({ id: 20, missing: true }),
				makeMember({ id: 30, missing: false })
			]
		};
		expect(postDeleteSelection(missingSibling, 10, 10)).toEqual({
			nextId: 30,
			dissolved: false,
			deletedCurrent: true
		});

		const onlyMissingLeft: EditionGroupDetail = {
			...group3,
			members: [makeMember({ id: 10, is_primary: true }), makeMember({ id: 20, missing: true })]
		};
		expect(postDeleteSelection(onlyMissingLeft, 10, 10)).toEqual({
			nextId: 20,
			dissolved: true,
			deletedCurrent: true
		});

		const single: EditionGroupDetail = { ...group3, members: [makeMember({ id: 10, is_primary: true })] };
		expect(postDeleteSelection(single, 10, 10)).toEqual({
			nextId: null,
			dissolved: true,
			deletedCurrent: true
		});
	});
});

describe('edition API helpers', () => {
	it('encodes group_editions=false only when ungrouped for search() and recent()', async () => {
		const urls: string[] = [];
		const mockFetch = vi.fn(async (input: RequestInfo | URL) => {
			urls.push(String(input));
			return Response.json({ items: [], total: 0, next_after: null, degraded: false });
		}) as unknown as typeof fetch;

		await search(mockFetch, { q: '', sort: 'date', group_editions: true });
		await search(mockFetch, { q: '', sort: 'date', group_editions: false });
		await recent(mockFetch, 20, 'series', true);
		await recent(mockFetch, 20, 'series', false);

		expect(urls).toEqual([
			'/api/search?q=&sort=date',
			'/api/search?q=&sort=date&group_editions=false',
			'/api/recent?limit=20&group=series',
			'/api/recent?limit=20&group=series&group_editions=false'
		]);
	});

	it('sends GET, POST, PATCH, and DELETE to /api/editions endpoints', async () => {
		const calls: { url: string; method: string; body?: string }[] = [];
		const mockFetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
			calls.push({
				url: String(input),
				method: init?.method ?? 'GET',
				body: typeof init?.body === 'string' ? init.body : undefined
			});
			return Response.json({ ok: true });
		}) as unknown as typeof fetch;

		await editionGroup(mockFetch, 5);
		await createEditionGroup(mockFetch, { archive_ids: [1, 2], primary_id: 1 });
		await updateEditionGroup(mockFetch, 5, { primary_id: 2 });
		await dissolveEditionGroup(mockFetch, 5);

		expect(calls).toEqual([
			{ url: '/api/editions/5', method: 'GET', body: undefined },
			{
				url: '/api/editions',
				method: 'POST',
				body: JSON.stringify({ archive_ids: [1, 2], primary_id: 1 })
			},
			{
				url: '/api/editions/5',
				method: 'PATCH',
				body: JSON.stringify({ primary_id: 2 })
			},
			{ url: '/api/editions/5', method: 'DELETE', body: undefined }
		]);
	});
});
