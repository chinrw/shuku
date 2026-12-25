import { describe, expect, it } from 'vitest';
import {
	scrubKeyTarget,
	scrubPageFromPoint,
	scrubProgressPercent,
	scrubVisualPercent
} from './readerScrub';

describe('scrubPageFromPoint', () => {
	const horizontalRect = { left: 20, top: 40, width: 300, height: 22 };
	const rotatedRect = { left: 340, top: 10, width: 22, height: 800 };

	it('maps LTR coordinates linearly and clamps out-of-bounds points', () => {
		const opts = { rotated: false, rtl: false, pageCount: 10 };
		expect(scrubPageFromPoint(20, 50, horizontalRect, opts)).toBe(0);
		expect(scrubPageFromPoint(-50, 50, horizontalRect, opts)).toBe(0);
		expect(scrubPageFromPoint(170, 50, horizontalRect, opts)).toBe(5);
		expect(scrubPageFromPoint(320, 50, horizontalRect, opts)).toBe(9);
		expect(scrubPageFromPoint(500, 50, horizontalRect, opts)).toBe(9);
	});

	it('inverts progress for RTL so right edge is page 0 and left edge is last page', () => {
		const opts = { rotated: false, rtl: true, pageCount: 10 };
		expect(scrubPageFromPoint(320, 50, horizontalRect, opts)).toBe(0);
		expect(scrubPageFromPoint(500, 50, horizontalRect, opts)).toBe(0);
		expect(scrubPageFromPoint(220, 50, horizontalRect, opts)).toBe(3);
		expect(scrubPageFromPoint(20, 50, horizontalRect, opts)).toBe(9);
		expect(scrubPageFromPoint(-40, 50, horizontalRect, opts)).toBe(9);
	});

	it('maps screen Y in 90°-rotated mode for both LTR and RTL', () => {
		const ltr = { rotated: true, rtl: false, pageCount: 5 };
		expect(scrubPageFromPoint(350, 10, rotatedRect, ltr)).toBe(0);
		expect(scrubPageFromPoint(350, 210, rotatedRect, ltr)).toBe(1);
		expect(scrubPageFromPoint(350, 410, rotatedRect, ltr)).toBe(2);
		expect(scrubPageFromPoint(350, 810, rotatedRect, ltr)).toBe(4);
		expect(scrubPageFromPoint(350, 1000, rotatedRect, ltr)).toBe(4);

		const rtl = { rotated: true, rtl: true, pageCount: 5 };
		expect(scrubPageFromPoint(350, 810, rotatedRect, rtl)).toBe(0);
		expect(scrubPageFromPoint(350, 610, rotatedRect, rtl)).toBe(1);
		expect(scrubPageFromPoint(350, 10, rotatedRect, rtl)).toBe(4);
		expect(scrubPageFromPoint(350, -30, rotatedRect, rtl)).toBe(4);
	});

	it('handles edge cases safely (pageCount <= 1, zero-span rect, non-finite inputs)', () => {
		expect(scrubPageFromPoint(150, 50, horizontalRect, { rotated: false, rtl: false, pageCount: 1 })).toBe(0);
		expect(scrubPageFromPoint(150, 50, horizontalRect, { rotated: false, rtl: true, pageCount: 1 })).toBe(0);
		expect(scrubPageFromPoint(150, 50, horizontalRect, { rotated: false, rtl: true, pageCount: 0 })).toBe(0);
		expect(scrubPageFromPoint(150, 50, { left: 0, top: 0, width: 0, height: 22 }, { rotated: false, rtl: true, pageCount: 10 })).toBe(0);
		expect(scrubPageFromPoint(150, 50, { left: 0, top: 0, width: 22, height: 0 }, { rotated: true, rtl: false, pageCount: 10 })).toBe(0);
		expect(scrubPageFromPoint(Number.NaN, 50, horizontalRect, { rotated: false, rtl: false, pageCount: 10 })).toBe(0);
	});
});

describe('scrubProgressPercent & scrubVisualPercent', () => {
	it('computes 0%..100% for multi-page books and 100% fill for single-page books', () => {
		expect(scrubProgressPercent(0, 1)).toBe(100);
		expect(scrubProgressPercent(0, 0)).toBe(100);
		expect(scrubProgressPercent(0, 5)).toBe(0);
		expect(scrubProgressPercent(2, 5)).toBe(50);
		expect(scrubProgressPercent(4, 5)).toBe(100);
		expect(scrubProgressPercent(99, 5)).toBe(100);
		expect(scrubProgressPercent(-3, 5)).toBe(0);
	});

	it('places visual thumb left→right in LTR and right→left in RTL', () => {
		expect(scrubVisualPercent(0, 5, false)).toBe(0);
		expect(scrubVisualPercent(4, 5, false)).toBe(100);
		expect(scrubVisualPercent(0, 5, true)).toBe(100);
		expect(scrubVisualPercent(1, 5, true)).toBe(75);
		expect(scrubVisualPercent(4, 5, true)).toBe(0);
		expect(scrubVisualPercent(0, 1, true)).toBe(50);
	});
});

describe('scrubKeyTarget', () => {
	it('respects RTL direction for Left/Right arrows and clamps Home/End/PageUp/PageDown', () => {
		expect(scrubKeyTarget('ArrowLeft', 2, 10, true)).toBe(3);
		expect(scrubKeyTarget('ArrowRight', 2, 10, true)).toBe(1);
		expect(scrubKeyTarget('ArrowLeft', 2, 10, false)).toBe(1);
		expect(scrubKeyTarget('ArrowRight', 2, 10, false)).toBe(3);
		expect(scrubKeyTarget('ArrowUp', 2, 10, true)).toBe(3);
		expect(scrubKeyTarget('ArrowDown', 2, 10, true)).toBe(1);
		expect(scrubKeyTarget('Home', 7, 10, true)).toBe(0);
		expect(scrubKeyTarget('End', 2, 10, true)).toBe(9);
		expect(scrubKeyTarget('PageDown', 2, 10, true)).toBe(7);
		expect(scrubKeyTarget('PageUp', 2, 10, true)).toBe(0);
		expect(scrubKeyTarget('PageDown', 10, 100, false)).toBe(20);
		expect(scrubKeyTarget('PageUp', 10, 100, false)).toBe(0);
		expect(scrubKeyTarget('Enter', 2, 10, false)).toBeNull();
		expect(scrubKeyTarget('ArrowLeft', 0, 1, true)).toBeNull();
	});
});
