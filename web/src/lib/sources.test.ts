import { describe, expect, it } from 'vitest';
import { ApiError, type ArchiveDetail, type ArchiveSourceRecord } from './api';
import {
	SOURCE_REVIEW_FILTERS,
	buildAddSourceTarget,
	buildClearPlaceholderAction,
	buildClearPrimaryAction,
	buildConfirmRoleAction,
	buildRejectAction,
	buildRestoreRejectedAction,
	buildSetPrimaryAction,
	conflictReasonLabel,
	evidenceKindLabel,
	hasSourceAttention,
	isConflictError,
	isPlaceholderSource,
	roleLabel,
	safeSourceHref,
	siteLabel,
	skipReasonLabel,
	snapshotFromDetail,
	statusLabel,
	untouchedFieldLabel
} from './sources';
import { tagRows } from './tags';

const makeRecord = (overrides: Partial<ArchiveSourceRecord> = {}): ArchiveSourceRecord => ({
	id: 1,
	archive_id: 18,
	site: 'ehentai',
	kind: 'url',
	key: 'https://e-hentai.org/g/999/testa/',
	url: 'https://e-hentai.org/g/999/testa/',
	external_id: '999',
	role: 'current_version',
	status: 'confirmed',
	is_primary: true,
	linked_image_revision: 0,
	stale_revision: false,
	note: '',
	created_at: 1,
	updated_at: 1,
	reviewed_at: 1,
	evidence: [],
	...overrides
});

describe('placeholder and safe source URL handling', () => {
	it('never turns nogalleryinehentai, bare IDs, or unsafe schemes into clickable external URLs', () => {
		expect(isPlaceholderSource('nogalleryinehentai')).toBe(true);
		expect(isPlaceholderSource('  NoGalleryInEHentai ')).toBe(true);
		expect(isPlaceholderSource('https://e-hentai.org/g/123/testa/')).toBe(false);
		expect(isPlaceholderSource(null)).toBe(false);

		expect(safeSourceHref('nogalleryinehentai')).toBeNull();
		expect(safeSourceHref('  NoGalleryInEHentai ')).toBeNull();
		expect(safeSourceHref('123456')).toBeNull();
		expect(safeSourceHref('gid:123456')).toBeNull();
		expect(safeSourceHref('localhost')).toBeNull();
		expect(safeSourceHref('javascript:alert(1)')).toBeNull();
		expect(safeSourceHref('data:text/html,hi')).toBeNull();
		expect(safeSourceHref('')).toBeNull();
		expect(safeSourceHref(null)).toBeNull();

		expect(safeSourceHref('https://e-hentai.org/g/123/testa/')).toBe(
			'https://e-hentai.org/g/123/testa/'
		);
		expect(safeSourceHref('example.org/gallery/99')).toBe('https://example.org/gallery/99');

		const rows = tagRows({
			tags: [{ namespace: 'source', values: ['example.org/gallery/99'] }],
			date_added: 1700000000,
			source_url: 'nogalleryinehentai'
		});
		const sourceRow = rows.find((row) => row.namespace === 'source');
		expect(sourceRow).toBeDefined();
		const marker = sourceRow!.values.find((value) => value.text === 'nogalleryinehentai');
		const lead = sourceRow!.values.find((value) => value.text === 'example.org/gallery/99');
		expect(marker?.href).toBeNull();
		expect(marker?.external).toBe(false);
		expect(lead?.href).toBe('https://example.org/gallery/99');
		expect(lead?.external).toBe(true);
	});
});

describe('source labels and attention detection', () => {
	it('covers roles, statuses, sites, evidence kinds, conflicts, skip reasons, and untouched fields', () => {
		expect(roleLabel('current_version')).toBe('当前版本');
		expect(roleLabel('repacked_same_pages')).toBe('同页重打包');
		expect(roleLabel('other_translation')).toBe('其他译本');
		expect(roleLabel('revision_or_historical')).toBe('修订或历史版本');
		expect(roleLabel('unverified_lead')).toBe('待核实线索');

		expect(statusLabel('confirmed')).toBe('已确认');
		expect(statusLabel('rejected')).toBe('已拒绝');
		expect(statusLabel('unverified')).toBe('待核实');

		expect(siteLabel('ehentai')).toBe('E-Hentai');
		expect(siteLabel('18comic')).toBe('18comic');
		expect(siteLabel('bangumi')).toBe('Bangumi');
		expect(siteLabel('anilist')).toBe('AniList');
		expect(siteLabel('nhentai')).toBe('nHentai');
		expect(siteLabel('url')).toBe('URL');

		expect(evidenceKindLabel('copy_merge')).toBe('精确副本合并');
		expect(evidenceKindLabel('human_review')).toBe('人工审核');
		expect(conflictReasonLabel('primary_revision_stale')).toContain('文件版本');
		expect(skipReasonLabel('placeholder_nogalleryinehentai')).toContain('nogalleryinehentai');
		expect(untouchedFieldLabel('progress')).toBe('阅读进度');
		expect(untouchedFieldLabel('files')).toBe('源文件');
	});

	it('detects attention only for conflicts, placeholders, stale revisions, or unverified leads', () => {
		expect(
			hasSourceAttention({
				source_conflict: false,
				source_placeholder: null,
				sources: [
					makeRecord(),
					makeRecord({
						id: 2,
						key: 'https://e-hentai.org/g/998/testb/',
						url: 'https://e-hentai.org/g/998/testb/',
						external_id: '998',
						role: 'revision_or_historical',
						status: 'confirmed',
						is_primary: false
					})
				]
			})
		).toBe(false);

		expect(
			hasSourceAttention({
				source_conflict: false,
				source_placeholder: 'nogalleryinehentai',
				sources: []
			})
		).toBe(true);

		expect(
			hasSourceAttention({
				source_conflict: false,
				source_placeholder: null,
				sources: [makeRecord({ stale_revision: true })]
			})
		).toBe(true);

		expect(
			hasSourceAttention({
				source_conflict: false,
				source_placeholder: null,
				sources: [makeRecord({ status: 'rejected', is_primary: false })]
			})
		).toBe(false);
	});
});

describe('review helpers and snapshot projection', () => {
	it('builds ArchiveSourceSnapshot from ArchiveDetail when additive fields are present', () => {
		const base: ArchiveDetail = {
			id: 42,
			title: 'Book',
			page_count: 20,
			is_new: false,
			progress: null,
			cover_url: '/api/archives/42/thumbnail',
			date_added: 1700000000,
			source_url: 'nogalleryinehentai',
			tags: [],
			categories: [],
			series: null,
			summary: '',
			file_size: 1024,
			path: 'book.cbz',
			missing: false,
			deletable: true
		};
		expect(snapshotFromDetail(base)).toBeNull();

		const full = snapshotFromDetail({
			...base,
			image_revision: 4,
			source_version: 2,
			source_placeholder: 'nogalleryinehentai',
			primary_source_id: null,
			source_conflict: true,
			conflict_reasons: ['placeholder_source_url'],
			source_records: [
				makeRecord({
					id: 7,
					archive_id: 42,
					role: 'unverified_lead',
					status: 'unverified',
					is_primary: false
				})
			]
		});
		expect(full?.archive_id).toBe(42);
		expect(full?.rescan_required).toBe(false);
		expect(full?.image_revision).toBe(4);
		expect(full?.source_version).toBe(2);
		expect(full?.source_placeholder).toBe('nogalleryinehentai');
		expect(full?.sources).toHaveLength(1);

		const rescanning = snapshotFromDetail({
			...base,
			rescan_required: true,
			image_revision: 4,
			source_version: 2,
			source_records: []
		});
		expect(rescanning?.rescan_required).toBe(true);

		const filterKeys = SOURCE_REVIEW_FILTERS.map((item) => item.value);
		expect(filterKeys).toContain('unverified');
		expect(filterKeys).toContain('stale');
	});

	it('resolves manual add-source form inputs into canonical url_or_gid targets', () => {
		expect(
			buildAddSourceTarget({
				url: 'https://exhentai.org/g/123/abcdef/',
				site: 'ehentai',
				externalId: ''
			})
		).toEqual({ value: 'https://exhentai.org/g/123/abcdef/' });

		expect(
			buildAddSourceTarget({ url: '', site: 'ehentai', externalId: '12345' })
		).toEqual({ value: 'gid:12345' });
		expect(
			buildAddSourceTarget({ url: '', site: 'ehentai', externalId: 'eh_gid:12345' })
		).toEqual({ value: 'gid:12345' });
		expect(
			buildAddSourceTarget({ url: '', site: '18comic', externalId: '777' })
		).toEqual({ value: 'https://18comic.vip/album/777' });
		expect(
			buildAddSourceTarget({ url: '', site: 'bangumi', externalId: '888' })
		).toEqual({ value: 'https://bgm.tv/subject/888' });
		expect(
			buildAddSourceTarget({ url: '', site: 'anilist', externalId: '999' })
		).toEqual({ value: 'https://anilist.co/manga/999' });
		expect(
			buildAddSourceTarget({ url: '', site: 'nhentai', externalId: '456' })
		).toEqual({ value: 'https://nhentai.net/g/456' });

		expect('error' in buildAddSourceTarget({ url: 'nogalleryinehentai', site: 'url', externalId: '' })).toBe(
			true
		);
		expect('error' in buildAddSourceTarget({ url: '', site: 'ehentai', externalId: 'abc' })).toBe(true);
		expect('error' in buildAddSourceTarget({ url: '', site: 'url', externalId: '123' })).toBe(true);
		expect('error' in buildAddSourceTarget({ url: '', site: 'ehentai', externalId: '' })).toBe(true);
	});

	it('builds safe review actions respecting primary and role constraints', () => {
		const lead = makeRecord({ id: 5, role: 'unverified_lead', status: 'unverified', is_primary: false });
		expect('error' in buildConfirmRoleAction(lead, 'unverified_lead')).toBe(true);

		expect(buildConfirmRoleAction(lead, 'other_translation')).toEqual({
			action: {
				type: 'update_source',
				source_id: 5,
				role: 'other_translation',
				status: 'confirmed',
				set_primary: false
			}
		});

		const primary = makeRecord({ id: 1, role: 'current_version', status: 'confirmed', is_primary: true });
		expect(buildConfirmRoleAction(primary, 'unverified_lead')).toEqual({
			action: {
				type: 'update_source',
				source_id: 1,
				role: 'unverified_lead',
				status: 'unverified',
				set_primary: false
			}
		});
		expect(buildConfirmRoleAction(primary, 'revision_or_historical')).toEqual({
			action: {
				type: 'update_source',
				source_id: 1,
				role: 'revision_or_historical',
				status: 'confirmed',
				set_primary: false
			}
		});

		expect(buildSetPrimaryAction(lead, 'repacked_same_pages')).toEqual({
			type: 'update_source',
			source_id: 5,
			role: 'repacked_same_pages',
			status: 'confirmed',
			set_primary: true
		});
		expect(buildSetPrimaryAction(lead, 'other_translation')).toEqual({
			type: 'update_source',
			source_id: 5,
			role: 'current_version',
			status: 'confirmed',
			set_primary: true
		});

		expect(buildRejectAction(5)).toEqual({
			type: 'update_source',
			source_id: 5,
			status: 'rejected',
			set_primary: false
		});
		expect(buildRestoreRejectedAction(5)).toEqual({
			type: 'update_source',
			source_id: 5,
			status: 'unverified',
			set_primary: false
		});
		expect(buildClearPrimaryAction()).toEqual({ type: 'clear_primary' });
		expect(buildClearPlaceholderAction('removed')).toEqual({
			type: 'clear_placeholder',
			note: 'removed'
		});

		expect(isConflictError(new ApiError(409, 'conflict'))).toBe(true);
		expect(isConflictError(new ApiError(400, 'bad request'))).toBe(false);
		expect(isConflictError(new Error('network'))).toBe(false);
	});
});
