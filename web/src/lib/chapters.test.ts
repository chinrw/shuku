import { describe, expect, it } from 'vitest';
import {
	buildChapterChunks,
	buildChapterEntries,
	CHAPTER_CHUNK_SIZE,
	defaultSeriesView,
	filterChapterEntries,
	findActiveChunkIndex,
	orderChapterEntries,
	parseChapterNumber,
	resolveJumpTarget,
	sliceChapterChunk
} from './chapters';
import { forAll } from './prop.test-util';

function makeItem(id: number, title: string) {
	return { id, title };
}

describe('parseChapterNumber', () => {
	it('parses CJK chapter, volume, decimal, zero, and bare labels', () => {
		expect(parseChapterNumber('第0话')).toBe(0);
		expect(parseChapterNumber('第00话')).toBe(0);
		expect(parseChapterNumber('第01话')).toBe(1);
		expect(parseChapterNumber('第12.5话')).toBe(12.5);
		expect(parseChapterNumber('第237话')).toBe(237);
		expect(parseChapterNumber('第10.2話_試看')).toBe(10.2);
		expect(parseChapterNumber('第3回')).toBe(3);
		expect(parseChapterNumber('第 02 巻')).toBe(2);
		expect(parseChapterNumber('12話')).toBe(12);
		expect(parseChapterNumber('3卷')).toBe(3);
		expect(parseChapterNumber('第１２．５话')).toBe(12.5);
	});

	it('parses English prefixes and bare numeric labels', () => {
		expect(parseChapterNumber('Vol. 3')).toBe(3);
		expect(parseChapterNumber('VOL_1')).toBe(1);
		expect(parseChapterNumber('Volume 12')).toBe(12);
		expect(parseChapterNumber('v03')).toBe(3);
		expect(parseChapterNumber('Ch.120')).toBe(120);
		expect(parseChapterNumber('Ch.12.5: Battle')).toBe(12.5);
		expect(parseChapterNumber('chapter 7.5')).toBe(7.5);
		expect(parseChapterNumber('Ep. 12')).toBe(12);
		expect(parseChapterNumber('#42')).toBe(42);
		expect(parseChapterNumber('No. 15')).toBe(15);
		expect(parseChapterNumber('032')).toBe(32);
		expect(parseChapterNumber('0')).toBe(0);
		expect(parseChapterNumber('000')).toBe(0);
		expect(parseChapterNumber('0.5')).toBe(0.5);
		expect(parseChapterNumber('001-005')).toBe(1);
		expect(parseChapterNumber('0001_1.姐姐1')).toBe(1);
		expect(parseChapterNumber('Act 9')).toBe(9);
	});

	it('returns null for extras and unnumbered labels', () => {
		expect(parseChapterNumber('')).toBeNull();
		expect(parseChapterNumber('番外')).toBeNull();
		expect(parseChapterNumber('番外1')).toBeNull();
		expect(parseChapterNumber('番外篇 2')).toBeNull();
		expect(parseChapterNumber('特典')).toBeNull();
		expect(parseChapterNumber('Extra 4')).toBeNull();
		expect(parseChapterNumber('Omake')).toBeNull();
		expect(parseChapterNumber('序章')).toBeNull();
		expect(parseChapterNumber('最终话')).toBeNull();
		expect(parseChapterNumber('v2ray')).toBeNull();
		expect(parseChapterNumber('1.2.3')).toBeNull();
	});
});

describe('filterChapterEntries and resolveJumpTarget', () => {
	const seriesName = '长篇连载';
	const sampleItems = [
		makeItem(1, '长篇连载 第0话 序幕'),
		makeItem(2, '长篇连载 第01话 出发'),
		makeItem(3, '长篇连载 第12话 转折'),
		makeItem(4, '长篇连载 第12.5话 幕间'),
		makeItem(5, '长篇连载 第112话 暗潮'),
		makeItem(6, '长篇连载 第120话 决战'),
		makeItem(7, '长篇连载 第237话 终局'),
		makeItem(8, '长篇连载 番外1 日常'),
		makeItem(9, '长篇连载 Extra Side Story')
	];
	const entries = buildChapterEntries(seriesName, sampleItems);

	it('prioritizes exact chapter number, then prefix, then contains for numeric queries', () => {
		const matches = filterChapterEntries(entries, '12');
		expect(matches.map((m) => m.item.id)).toEqual([3, 4, 6, 5]);
		expect(resolveJumpTarget(entries, '12')?.item.id).toBe(3);

		expect(resolveJumpTarget(entries, '0')?.item.id).toBe(1);
		expect(resolveJumpTarget(entries, '12.5')?.item.id).toBe(4);
		expect(resolveJumpTarget(entries, '237')?.item.id).toBe(7);
		expect(resolveJumpTarget(entries, '１２')?.item.id).toBe(3);
	});

	it('does not let extras hijack exact main chapter numbers', () => {
		const matches = filterChapterEntries(entries, '1');
		expect(matches[0].item.id).toBe(2);
		expect(matches.map((m) => m.item.id)).toContain(8);
		expect(resolveJumpTarget(entries, '1')?.item.id).toBe(2);
	});

	it('supports partial decimal input while typing', () => {
		const matches = filterChapterEntries(entries, '12.');
		expect(matches.map((m) => m.item.id)).toEqual([4]);
	});

	it('falls back to 1-based ordinal when no exact chapter number matches', () => {
		const unnumbered = buildChapterEntries('无编号作品', [
			makeItem(10, '无编号作品 序幕'),
			makeItem(20, '无编号作品 相遇'),
			makeItem(30, '无编号作品 告别')
		]);
		expect(filterChapterEntries(unnumbered, '2').map((e) => e.item.id)).toEqual([20]);
		expect(resolveJumpTarget(unnumbered, '3')?.item.id).toBe(30);
		expect(filterChapterEntries(unnumbered, '4')).toEqual([]);

		// When prefix/contains exist without an exact match, ordinal fallback comes after them.
		const withGap = buildChapterEntries('连载', [
			makeItem(1, '连载 第1话'),
			makeItem(2, '连载 第2话'),
			makeItem(3, '连载 第4话'),
			makeItem(4, '连载 第30话')
		]);
		expect(filterChapterEntries(withGap, '3').map((e) => e.item.id)).toEqual([4, 3]);
	});

	it('does not match every chapter when the series title itself starts with digits', () => {
		const numberedSeries = buildChapterEntries('86', [
			makeItem(1, '86 第01话'),
			makeItem(2, '86 第02话'),
			makeItem(86, '86 第86话')
		]);
		const matches = filterChapterEntries(numberedSeries, '86');
		expect(matches.map((e) => e.item.id)).toEqual([86]);
	});

	it('filters case-insensitively across label and full title for text queries', () => {
		expect(filterChapterEntries(entries, 'side story').map((e) => e.item.id)).toEqual([9]);
		expect(filterChapterEntries(entries, '番外').map((e) => e.item.id)).toEqual([8]);
		expect(filterChapterEntries(entries, '决战').map((e) => e.item.id)).toEqual([6]);
		// Full title search matches the series name as well.
		expect(filterChapterEntries(entries, '长篇连载').length).toBe(entries.length);
		// Formatted chapter text also finds zero-padded equivalents.
		expect(filterChapterEntries(entries, '第1话').map((e) => e.item.id)).toEqual([2]);
	});

	it('returns all ordered entries on blank query and null jump target', () => {
		const desc = orderChapterEntries(entries, 'desc');
		expect(filterChapterEntries(desc, '   ').map((e) => e.item.id)).toEqual(desc.map((e) => e.item.id));
		expect(resolveJumpTarget(desc, '')).toBeNull();
		expect(resolveJumpTarget(desc, '   ')).toBeNull();
	});
});

describe('chunking and active range lookup', () => {
	function seriesOf(count: number) {
		const items = Array.from({ length: count }, (_, i) => makeItem(i + 1, `作品 第${i + 1}话`));
		return buildChapterEntries('作品', items);
	}

	it('chunks 300+ chapters into 50-item ranges in ascending and descending order', () => {
		const entries = seriesOf(312);
		const ascChunks = buildChapterChunks(entries);
		expect(ascChunks.map((c) => c.label)).toEqual([
			'1–50',
			'51–100',
			'101–150',
			'151–200',
			'201–250',
			'251–300',
			'301–312'
		]);
		expect(findActiveChunkIndex(entries, 1)).toBe(0);
		expect(findActiveChunkIndex(entries, 50)).toBe(0);
		expect(findActiveChunkIndex(entries, 51)).toBe(1);
		expect(findActiveChunkIndex(entries, 312)).toBe(6);
		expect(findActiveChunkIndex(entries, 999)).toBe(-1);
		expect(findActiveChunkIndex(entries, null)).toBe(-1);

		const desc = orderChapterEntries(entries, 'desc');
		const descChunks = buildChapterChunks(desc);
		expect(descChunks.map((c) => c.label)).toEqual([
			'312–263',
			'262–213',
			'212–163',
			'162–113',
			'112–63',
			'62–13',
			'12–1'
		]);
		expect(findActiveChunkIndex(desc, 312)).toBe(0);
		expect(findActiveChunkIndex(desc, 263)).toBe(0);
		expect(findActiveChunkIndex(desc, 262)).toBe(1);
		expect(findActiveChunkIndex(desc, 1)).toBe(6);

		const slice = sliceChapterChunk(desc, descChunks, 0);
		expect(slice.length).toBe(CHAPTER_CHUNK_SIZE);
		expect(slice[0].item.id).toBe(312);
		expect(slice[49].item.id).toBe(263);
	});

	it('formats single-item remainder chunks cleanly and handles empty series', () => {
		const entries = seriesOf(51);
		expect(buildChapterChunks(entries).map((c) => c.label)).toEqual(['1–50', '51']);
		expect(buildChapterChunks(orderChapterEntries(entries, 'desc')).map((c) => c.label)).toEqual([
			'51–2',
			'1'
		]);
		expect(buildChapterChunks([])).toEqual([]);
		expect(sliceChapterChunk([], [], 0)).toEqual([]);
	});

	it('property: chunks partition ordered entries completely and locate any active item', () => {
		forAll(
			'chapter-chunks',
			(rng) => ({
				count: rng.int(0, 620),
				sort: rng.bool() ? ('asc' as const) : ('desc' as const),
				activeOffset: rng.int(-1, 625)
			}),
			({ count, sort, activeOffset }) => {
				const canonical = seriesOf(count);
				const ordered = orderChapterEntries(canonical, sort);
				const chunks = buildChapterChunks(ordered, CHAPTER_CHUNK_SIZE);
				const reconstructed = chunks.flatMap((_, idx) => sliceChapterChunk(ordered, chunks, idx));
				expect(reconstructed.map((e) => e.item.id)).toEqual(ordered.map((e) => e.item.id));

				for (let i = 0; i < chunks.length; i++) {
					const chunk = chunks[i];
					const len = chunk.end - chunk.start;
					if (i < chunks.length - 1) expect(len).toBe(CHAPTER_CHUNK_SIZE);
					else expect(len).toBeGreaterThanOrEqual(1);
					expect(len).toBeLessThanOrEqual(CHAPTER_CHUNK_SIZE);
					if (sort === 'asc') expect(chunk.from).toBeLessThanOrEqual(chunk.to);
					else expect(chunk.from).toBeGreaterThanOrEqual(chunk.to);
				}

				const activeId = activeOffset >= 0 && activeOffset < count ? ordered[activeOffset].item.id : null;
				const found = findActiveChunkIndex(ordered, activeId, CHAPTER_CHUNK_SIZE);
				if (activeId === null) {
					expect(found).toBe(-1);
				} else {
					expect(found).toBeGreaterThanOrEqual(0);
					expect(found).toBeLessThan(chunks.length);
					const slice = sliceChapterChunk(ordered, chunks, found);
					expect(slice.some((e) => e.item.id === activeId)).toBe(true);
				}
			},
			{ runs: 150 }
		);
	});
});

describe('defaultSeriesView', () => {
	it('defaults to compact grid only for chapter series with more than 24 entries', () => {
		expect(defaultSeriesView('chapter', 11)).toBe('covers');
		expect(defaultSeriesView('chapter', 24)).toBe('covers');
		expect(defaultSeriesView('chapter', 25)).toBe('compact');
		expect(defaultSeriesView('chapter', 300)).toBe('compact');
		expect(defaultSeriesView('volume', 25)).toBe('covers');
		expect(defaultSeriesView('volume', 100)).toBe('covers');
		expect(defaultSeriesView(null, 50)).toBe('covers');
		expect(defaultSeriesView(undefined, 200)).toBe('covers');
	});
});
