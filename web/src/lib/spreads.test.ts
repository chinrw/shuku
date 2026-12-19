import { describe, expect, it } from 'vitest';
import { forAll, shrinkArray } from './prop.test-util';
import {
	buildSpreads,
	isSplittableSpread,
	originalDimensions,
	pageHalf,
	SPLIT_MIN_RATIO,
	turnPage,
	withPageOrientation
} from './spreads';

const tall = { width: 1200, height: 1700 };
const wide = { width: 2400, height: 1700 };
const slightlyWide = { width: 1150, height: 1000 };
const narrowSpread = { width: 1200, height: 1000 };

it('reports original pixels in display orientation, even when reading a scaled image', () => {
	const file = { width: 3200, height: 1700 };
	expect(originalDimensions(file, { width: 1440, height: 2710 })).toEqual({ width: 1700, height: 3200 });
	expect(originalDimensions(file, { width: 1440, height: 765 })).toEqual(file);
});

describe('buildSpreads', () => {
	it('shows the cover alone and pairs the following pages', () => {
		expect(buildSpreads([tall, tall, tall, tall, tall])).toEqual([[0], [1, 2], [3, 4]]);
	});

	it('leaves a trailing odd page alone', () => {
		expect(buildSpreads([tall, tall, tall, tall])).toEqual([[0], [1, 2], [3]]);
	});

	it('shows wide pages alone because they already are spreads', () => {
		expect(buildSpreads([tall, tall, wide, tall, tall])).toEqual([[0], [1], [2], [3, 4]]);
	});

	it('handles books with no pages', () => {
		expect(buildSpreads([])).toEqual([]);
	});

	it('keeps the same layout for rounded variants but regroups when the browser rotates a page', () => {
		const files = [tall, { width: 2500, height: 3400 }, tall];
		expect(withPageOrientation(files, 1, { width: 1440, height: 1958 })).toBe(files);
		const rotated = withPageOrientation(files, 1, wide);
		expect(buildSpreads(rotated)).toEqual([[0], [1], [2]]);
		expect(buildSpreads(files)).toEqual([[0], [1, 2]]);
	});

	it('incremental orientation changes always match grouping by the latest measured sizes', () => {
		forAll(
			'measured-spreads',
			(rng) => {
				const sizes = [tall, wide, { width: 0, height: 0 }, { width: 100, height: 100 }];
				const files = rng.array(1, 32, (r) => r.pick(sizes));
				const updates = rng.array(1, 16, (r) => ({ index: r.int(0, files.length - 1), size: r.pick(sizes) }));
				return { files, updates };
			},
			({ files, updates }) => {
				const actual = files.slice();
				let layout = files;
				for (const { index, size } of updates) {
					actual[index] = size;
					layout = withPageOrientation(layout, index, size);
					expect(buildSpreads(layout)).toEqual(buildSpreads(actual));
				}
			}
		);
	});
});

describe('portrait spread reading', () => {
	const pages = [tall, wide, wide, tall];
	const split = (i: number) => pageHalf(pages[i], true, true, false) !== null;

	it.each([
		[true, 'right', 'left'],
		[false, 'left', 'right']
	] as const)('reads both halves in order (rtl=%s)', (rtl, first, second) => {
		expect(pageHalf(wide, true, rtl, false)).toBe(first);
		expect(pageHalf(wide, true, rtl, true)).toBe(second);
	});

	it('keeps portrait, square, slightly-wide single pages and unknown pages whole, or any page outside split mode', () => {
		expect(SPLIT_MIN_RATIO).toBe(1.2);
		for (const page of [
			tall,
			{ width: 100, height: 100 },
			slightlyWide,
			{ width: 1199, height: 1000 },
			{ width: 100, height: 0 },
			undefined
		]) {
			expect(isSplittableSpread(page)).toBe(false);
			expect(pageHalf(page, true, true, false)).toBeNull();
		}
		for (const page of [narrowSpread, { width: 2240, height: 1760 }, wide]) {
			expect(isSplittableSpread(page)).toBe(true);
			expect(pageHalf(page, true, true, false)).toBe('right');
			expect(pageHalf(page, true, false, false)).toBe('left');
		}
		expect(pageHalf(wide, false, true, true)).toBeNull();
	});

	it('still keeps slightly-wide pages unpaired in landscape dual-page spreads without splitting them in portrait', () => {
		expect(buildSpreads([tall, tall, slightlyWide, tall, tall])).toEqual([[0], [1], [2], [3, 4]]);
		expect(pageHalf(slightlyWide, true, true, false)).toBeNull();
	});

	it('turns forward and backward across adjacent scans without skipping a half or changing page numbers', () => {
		const positions = [
			{ page: 0, second: false }, { page: 1, second: false }, { page: 1, second: true },
			{ page: 2, second: false }, { page: 2, second: true }, { page: 3, second: false }
		];
		for (const [i, { page, second }] of positions.entries()) {
			for (const delta of [-1, 1]) {
				const adjacent = pages[page + delta] ? page + delta : undefined;
				expect(turnPage(page, second, delta, adjacent, split)).toEqual(positions[i + delta] ?? null);
			}
		}
	});

	it('reads both halves even when the whole book is one wide scan', () => {
		expect(turnPage(0, false, 1, undefined, () => true)).toEqual({ page: 0, second: true });
		expect(turnPage(0, true, 1, undefined, () => true)).toBeNull();
		expect(turnPage(0, true, -1, undefined, () => true)).toEqual({ page: 0, second: false });
	});

	it('property: originalDimensions, buildSpreads, pageHalf and turnPage satisfy full bijective invariants', () => {
		forAll(
			'spreads-and-turns',
			(rng) => ({
				rtl: rng.bool(),
				splitPortrait: rng.bool(),
				pages: rng.array(0, 12, (r) => ({
					width: r.pick([0, 600, 1000, 1150, 1199, 1200, 2400]),
					height: r.pick([0, 600, 1000, 1700, 2400])
				})),
				display: { width: rng.int(100, 3000), height: rng.int(100, 3000) }
			}),
			({ rtl, splitPortrait, pages, display }) => {
				for (const page of pages) {
					const orig = originalDimensions(page, display);
					expect(orig.width * orig.height).toBe(page.width * page.height);
					expect((orig.width - orig.height) * (display.width - display.height)).toBeGreaterThanOrEqual(0);

					const firstHalf = pageHalf(page, splitPortrait, rtl, false);
					const secondHalf = pageHalf(page, splitPortrait, rtl, true);
					const expectedSplit = splitPortrait && page.height > 0 && page.width * 5 >= page.height * 6;
					if (expectedSplit) {
						expect(new Set([firstHalf, secondHalf])).toEqual(new Set(['left', 'right']));
					} else {
						expect(firstHalf).toBeNull();
						expect(secondHalf).toBeNull();
					}
				}

				// buildSpreads 构成 [0..n-1] 的有序无重叠划分，封面与宽页单独成屏。
				const spreads = buildSpreads(pages);
				expect(spreads.flat()).toEqual(pages.map((_, i) => i));
				for (const spread of spreads) {
					expect(spread.length === 1 || spread.length === 2).toBe(true);
					if (spread.length === 2) {
						expect(spread[0]).toBeGreaterThan(0);
						expect(pages[spread[0]].width <= pages[spread[0]].height).toBe(true);
						expect(pages[spread[1]].width <= pages[spread[1]].height).toBe(true);
					}
				}

				// turnPage 正翻到底再倒翻回起点形成精确双射，不漏半页也不跳页。
				if (pages.length === 0) return;
				const isSplit = (i: number) => pageHalf(pages[i], splitPortrait, rtl, false) !== null;
				const forward: { page: number; second: boolean }[] = [];
				let pos: { page: number; second: boolean } | null = { page: 0, second: false };
				while (pos !== null) {
					forward.push(pos);
					const adj = pos.page + 1 < pages.length ? pos.page + 1 : undefined;
					pos = turnPage(pos.page, pos.second, 1, adj, isSplit);
				}
				const backward: { page: number; second: boolean }[] = [];
				pos = forward.at(-1)!;
				while (pos !== null) {
					backward.push(pos);
					const adj = pos.page - 1 >= 0 ? pos.page - 1 : undefined;
					pos = turnPage(pos.page, pos.second, -1, adj, isSplit);
				}
				expect(backward.reverse()).toEqual(forward);
			},
			{
				runs: 200,
				shrink: (v) => [...shrinkArray(v.pages)].map((pages) => ({ ...v, pages }))
			}
		);
	});
});
