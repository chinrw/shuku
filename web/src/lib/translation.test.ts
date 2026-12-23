import { afterEach, describe, expect, it, vi } from 'vitest';
import { applyTagTranslation, updateTranslationDb, type TranslationStatus } from './admin';
import {
	DEFAULT_TRANSLATION_URL,
	formatTranslationApplySummary,
	formatTranslationStatusLine,
	formatTranslationUpdateMessage,
	translationSettingsChanged
} from './translation';

describe('translation helpers and admin API wrappers', () => {
	afterEach(() => {
		vi.unstubAllGlobals();
	});

	it('detects unsaved translation setting changes while ignoring URL whitespace', () => {
		const base = { enabled: true, url: DEFAULT_TRANSLATION_URL, auto_update: true };
		expect(translationSettingsChanged(base, null)).toBe(false);
		expect(translationSettingsChanged({ ...base, url: ` ${DEFAULT_TRANSLATION_URL} ` }, base)).toBe(
			false
		);
		expect(translationSettingsChanged({ ...base, enabled: false }, base)).toBe(true);
		expect(translationSettingsChanged({ ...base, auto_update: false }, base)).toBe(true);
		expect(
			translationSettingsChanged({ ...base, url: 'https://example.org/db.text.json' }, base)
		).toBe(true);
	});

	it('formats loaded status, update result, and dry-run/live apply summaries', () => {
		const now = 1_750_000_000_000;
		const status: TranslationStatus = {
			enabled: true,
			url: DEFAULT_TRANSLATION_URL,
			auto_update: true,
			path: '/var/lib/shuku/doujinshi/db.text.json',
			entries: 45272,
			updated_at: now - 3 * 3600_000,
			error: null,
			last_update_error: null
		};
		expect(formatTranslationStatusLine(status, now)).toBe(
			'已载入 45,272 条翻译 · 更新于 3 小时前（/var/lib/shuku/doujinshi/db.text.json）'
		);
		expect(formatTranslationStatusLine({ ...status, updated_at: null }, now)).toBe(
			'已载入 45,272 条翻译（/var/lib/shuku/doujinshi/db.text.json）'
		);
		expect(formatTranslationStatusLine({ ...status, entries: null }, now)).toBeNull();

		expect(
			formatTranslationUpdateMessage({
				updated: true,
				entries: 45272,
				size_bytes: 4_298_183,
				updated_at: now,
				source_url: DEFAULT_TRANSLATION_URL
			})
		).toBe('已更新翻译库：45,272 条（4.10 MiB）');
		expect(
			formatTranslationUpdateMessage({
				updated: false,
				entries: 45272,
				size_bytes: 4_298_183,
				updated_at: now,
				source_url: DEFAULT_TRANSLATION_URL
			})
		).toBe('翻译库已是最新：45,272 条（4.10 MiB）');

		expect(
			formatTranslationApplySummary({
				dry_run: true,
				tags_matched: 0,
				archives_affected: 0,
				tags_merged: 0,
				sample: []
			})
		).toBe('存量标签已是最新，无需翻译。');
		expect(
			formatTranslationApplySummary({
				dry_run: true,
				tags_matched: 1200,
				archives_affected: 850,
				tags_merged: 420,
				sample: [{ from: 'female:big breasts', to: '女性:巨乳', count: 810 }]
			})
		).toBe('预计翻译 1,200 个标签，涉及 850 本书，其中 420 个将与已有中文标签合并。');
		expect(
			formatTranslationApplySummary({
				dry_run: false,
				tags_matched: 1200,
				archives_affected: 850,
				tags_merged: 420,
				sample: []
			})
		).toBe('已完成：翻译 1,200 个标签，涉及 850 本书（合并 420 个已有标签）。');
	});

	it('posts to translation update and apply endpoints with expected payloads', async () => {
		const fetchMock = vi
			.fn()
			.mockResolvedValueOnce(
				new Response(
					JSON.stringify({
						updated: true,
						entries: 45272,
						size_bytes: 4298183,
						updated_at: 1750000000000,
						source_url: DEFAULT_TRANSLATION_URL
					}),
					{ status: 200, headers: { 'content-type': 'application/json' } }
				)
			)
			.mockResolvedValueOnce(
				new Response(
					JSON.stringify({
						dry_run: true,
						tags_matched: 2,
						archives_affected: 3,
						tags_merged: 1,
						sample: [{ from: '其他:ai generated', to: '其他:AI生成', count: 3 }]
					}),
					{ status: 200, headers: { 'content-type': 'application/json' } }
				)
			);
		vi.stubGlobal('fetch', fetchMock);

		const updated = await updateTranslationDb();
		expect(updated.updated).toBe(true);
		expect(updated.entries).toBe(45272);
		expect(fetchMock).toHaveBeenNthCalledWith(1, '/api/admin/metadata/translation/update', {
			method: 'POST'
		});

		const preview = await applyTagTranslation(true);
		expect(preview.dry_run).toBe(true);
		expect(preview.tags_matched).toBe(2);
		expect(fetchMock).toHaveBeenNthCalledWith(
			2,
			'/api/admin/metadata/translation/apply',
			expect.objectContaining({
				method: 'POST',
				body: JSON.stringify({ dry_run: true })
			})
		);
	});
});
