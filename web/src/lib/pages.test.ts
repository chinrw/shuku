import { describe, expect, it } from 'vitest';
import { forAll } from './prop.test-util';
import { isPageSize, PAGE_SIZES, pageCount, pageNumbers } from './pages';

describe('pageNumbers', () => {
	it('shows every page when there are few', () => {
		expect(pageNumbers(1, 1)).toEqual([1]);
		expect(pageNumbers(2, 5)).toEqual([1, 2, 3, 4, 5]);
	});

	it('keeps the ends and two pages around the current one', () => {
		expect(pageNumbers(10, 20)).toEqual([1, null, 8, 9, 10, 11, 12, null, 20]);
		expect(pageNumbers(1, 20)).toEqual([1, 2, 3, null, 20]);
		expect(pageNumbers(20, 20)).toEqual([1, null, 18, 19, 20]);
	});

	it('treats a page past the end as the last page', () => {
		expect(pageNumbers(Number.MAX_SAFE_INTEGER, 20)).toEqual([1, null, 18, 19, 20]);
	});

	it('fills a one-page gap instead of an ellipsis', () => {
		expect(pageNumbers(5, 20)).toEqual([1, 2, 3, 4, 5, 6, 7, null, 20]);
	});

	it('property: always starts at 1, ends at total, strictly increases, and omits single-page ellipses', () => {
		forAll(
			'page-numbers',
			(rng) => ({ total: rng.int(1, 500), current: rng.int(-5, 520) }),
			({ total, current }) => {
				const list = pageNumbers(current, total);
				expect(list[0]).toBe(1);
				expect(list.at(-1)).toBe(total);
				let prev: number | null = null;
				for (let i = 0; i < list.length; i++) {
					const item = list[i];
					if (item === null) {
						expect(i).toBeGreaterThan(0);
						expect(i).toBeLessThan(list.length - 1);
						const left = list[i - 1];
						const right = list[i + 1];
						expect(typeof left).toBe('number');
						expect(typeof right).toBe('number');
						expect((right as number) - (left as number)).toBeGreaterThanOrEqual(3);
					} else {
						expect(item).toBeGreaterThanOrEqual(1);
						expect(item).toBeLessThanOrEqual(total);
						if (prev !== null) expect(item).toBeGreaterThan(prev);
						prev = item;
					}
				}
			},
			{ runs: 300 }
		);
	});
});

describe('pageCount', () => {
	it('rounds up and is at least one', () => {
		expect(pageCount(0, 100)).toBe(1);
		expect(pageCount(100, 100)).toBe(1);
		expect(pageCount(101, 100)).toBe(2);
		expect(pageCount(101, 50)).toBe(3);
	});

	it('property: bounds total items tightly and is at least 1', () => {
		forAll(
			'page-count',
			(rng) => ({ total: rng.int(0, 500_000), size: rng.pick(PAGE_SIZES) }),
			({ total, size }) => {
				const count = pageCount(total, size);
				expect(count).toBeGreaterThanOrEqual(1);
				if (total > 0) {
					expect((count - 1) * size).toBeLessThan(total);
					expect(count * size).toBeGreaterThanOrEqual(total);
				}
			},
			{ runs: 200 }
		);
	});
});

describe('isPageSize', () => {
	it('accepts only the offered sizes', () => {
		expect(isPageSize(50)).toBe(true);
		expect(isPageSize(200)).toBe(true);
		expect(isPageSize(150)).toBe(false);
		expect(isPageSize('100')).toBe(false);
	});
});
