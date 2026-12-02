import { describe, expect, it } from 'vitest';
import { buildSpreads, originalDimensions, pageHalf, turnPage } from './spreads';

const tall = { width: 1200, height: 1700 };
const wide = { width: 2400, height: 1700 };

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

	it('keeps portrait, square and unknown pages whole, or any page outside split mode', () => {
		for (const page of [tall, { width: 100, height: 100 }, { width: 100, height: 0 }, undefined]) {
			expect(pageHalf(page, true, true, false)).toBeNull();
		}
		expect(pageHalf(wide, false, true, true)).toBeNull();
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
});
