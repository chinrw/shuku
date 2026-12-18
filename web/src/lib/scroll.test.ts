import { expect, it } from 'vitest';
import { forAll } from './prop.test-util';
import { ScrollPosition, scrollWindow, upscaleScrollMountWindow, upscaleScrollWindow } from './scroll';

function reader(heights: number[], clientHeight: number) {
	const scrollHeight = Math.max(clientHeight, heights.reduce((sum, height) => sum + height, 0));
	const view = { scrollTop: 0, clientHeight, scrollHeight };
	let offset = 0;
	const slots = heights.map((height) => {
		const offsetTop = offset;
		offset += height;
		return {
			offsetTop,
			scrollIntoView: () => { view.scrollTop = Math.min(offsetTop, scrollHeight - clientHeight); }
		};
	});
	return { view, slots, position: new ScrollPosition(view, slots) };
}

it.each([
	{ heights: [341, 1560], afterScroll: 1 },
	{ heights: [1560, 341], afterScroll: 0 },
	{ heights: [341, 341], afterScroll: null }
])('does not double-count positioning as user scrolling: $heights', ({ heights, afterScroll }) => {
	const { view, position } = reader(heights, 797);
	for (const page of [0, 1, 0]) {
		position.jump(page);
		expect(position.middle()).toBeNull();
	}
	view.scrollTop = Math.min(140, view.scrollHeight - view.clientHeight);
	expect(position.middle()).toBe(afterScroll);
});

it('ignores a resize that clamps the viewport to its new end', () => {
	const { view, position } = reader([1560, 341], 797);
	position.jump(1);
	view.clientHeight += 100;
	view.scrollTop -= 100;
	expect(position.middle()).toBeNull();
});

it('keeps the jump target when earlier pages change height and the browser restores its anchor', () => {
	const { view, slots, position } = reader([1170, 130, 1170], 797);
	position.jump(1);
	slots[1].offsetTop = 130;
	slots[2].offsetTop = 260;
	view.scrollHeight = 1430;
	view.scrollTop = 130.5;
	expect(position.middle()).toBeNull();
	view.scrollTop += 80;
	expect(position.middle()).toBe(2);
});

it('matches linear top-edge navigation and midpoint lookup on arbitrary page heights', () => {
	forAll(
		'scroll-offsets',
		(rng) => ({
			heights: rng.array(1, 150, (r) => r.int(0, 120)),
			height: rng.int(40, 800),
			offset: rng.int(0, 50_000) / 4,
			index: rng.int(0, 149)
		}),
		({ heights, height, offset, index }) => {
			const { view, slots, position } = reader(heights, height);
			const page = index % slots.length;
			position.jump(page);
			expect(position.middle()).toBeNull();
			const initial = view.scrollTop;
			const top = Math.min(offset, view.scrollHeight - view.clientHeight);
			view.scrollTop = top;
			const at = slots.findLastIndex((slot) => slot.offsetTop <= top + height / 2);
			expect(position.middle()).toBe(Math.abs(top - initial) < 1 ? null : at);
			expect(position.middle()).toBeNull();
			for (const y of [top, slots[page].offsetTop + 1, slots[page].offsetTop - 1]) {
				if (y >= view.scrollHeight - view.clientHeight - 1) continue;
				for (const direction of [-1, 1] as const) {
					view.scrollTop = y;
					const target = direction > 0
						? slots.findIndex((slot) => slot.offsetTop > y + 1)
						: slots.findLastIndex((slot) => slot.offsetTop < y - 1);
					expect(position.adjacent(page, direction)).toBe(target === -1 ? null : target);
				}
			}
		}
	);
});

it('toolbar navigation reaches every short page in both directions even when the viewport cannot move', () => {
	function walk(heights: number[], viewport: number) {
		const { position } = reader(heights, viewport);
		const last = heights.length - 1;
		position.jump(0);
		for (const direction of [1, -1] as const) {
			let page = direction > 0 ? 0 : last;
			for (let i = 0; i < last; i++) {
				expect(position.adjacent(page, direction)).toBe(page + direction);
				page += direction;
				position.jump(page);
				expect(position.middle()).toBeNull();
			}
			expect(position.adjacent(page, direction)).toBeNull();
		}
	}
	walk([120, 100, 90], 800);
	walk([1600, 100, 90, 80], 800);
	forAll(
		'scroll-toolbar',
		(rng) => ({ heights: rng.array(1, 25, (r) => r.int(2, 300)), viewport: rng.int(100, 1600) }),
		({ heights, viewport }) => walk(heights, viewport)
	);
});

it('moves back to the top of a tall last image before moving to the previous image', () => {
	const { position, view } = reader([300, 2000], 800);
	view.scrollTop = 1500;
	expect(position.adjacent(1, -1)).toBe(1);
	position.jump(1);
	expect(position.adjacent(1, -1)).toBe(0);
});

it('a jump near the end of a long scroll only queries logarithmically many offsets', () => {
	let reads = 0;
	const slots = Array.from({ length: 10_000 }, (_, i) => ({
		get offsetTop() { reads++; return i * 100; },
		scrollIntoView() {}
	}));
	const view = { scrollTop: 800_000, clientHeight: 800, scrollHeight: 1_000_000 };
	const position = new ScrollPosition(view, slots);
	expect(position.adjacent(8000, 1)).toBe(8001);
	view.scrollTop = 800_100;
	expect(position.middle()).toBe(8005);
	expect(reads).toBeLessThanOrEqual(2 * Math.ceil(Math.log2(slots.length)) + 1);
});

it('mounts precisely the observer window plus the four-page buffer, even after a distant jump', () => {
	forAll(
		'scroll-window',
		(rng) => {
			const last = rng.int(0, 200);
			return { last, current: rng.int(0, last), observed: rng.array(0, 20, (r) => r.int(0, last)) };
		},
		({ last, current, observed }) => {
			const pages = Array.from({ length: last + 1 }, (_, i) => i);
			const expected = pages.filter((i) => Math.abs(i - current) <= 4 || observed.includes(i));
			expect(scrollWindow(new Set(observed), current, last)).toEqual(new Set(expected));
		}
	);
});

it('caps scroll mounting ahead of current strictly to prefetchAhead when upscaling is active', () => {
	const wideObserved = new Set([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
	expect(upscaleScrollWindow(wideObserved, 5, 20, 0)).toEqual(new Set([3, 4, 5]));
	expect(upscaleScrollWindow(wideObserved, 5, 20, 1)).toEqual(new Set([3, 4, 5, 6]));
	expect(upscaleScrollWindow(wideObserved, 5, 20, 2)).toEqual(new Set([3, 4, 5, 6, 7]));
	expect(upscaleScrollWindow(wideObserved, 5, 20, 3)).toEqual(new Set([3, 4, 5, 6, 7, 8]));
	expect(upscaleScrollWindow(wideObserved, 5, 20, 5)).toEqual(new Set([3, 4, 5, 6, 7, 8, 9, 10]));
	// Without observed behind pages, still keeps current - 1 and current..current+prefetchAhead.
	expect(upscaleScrollWindow(new Set(), 5, 20, 2)).toEqual(new Set([4, 5, 6, 7]));
	// Clamps cleanly at book boundaries.
	expect(upscaleScrollWindow(new Set([0, 1, 2, 3]), 0, 10, 0)).toEqual(new Set([0]));
	expect(upscaleScrollWindow(new Set([7, 8, 9, 10]), 10, 10, 5)).toEqual(new Set([8, 9, 10]));

	forAll(
		'upscale-scroll-window',
		(rng) => {
			const last = rng.int(0, 100);
			return {
				last,
				current: rng.int(0, last),
				prefetchAhead: rng.pick([0, 1, 2, 3, 5]),
				observed: rng.array(0, 25, (r) => r.int(0, last))
			};
		},
		({ last, current, prefetchAhead, observed }) => {
			const result = upscaleScrollWindow(new Set(observed), current, last, prefetchAhead);
			expect(result.has(current)).toBe(true);
			if (current > 0) expect(result.has(current - 1)).toBe(true);
			for (let i = current; i <= Math.min(last, current + prefetchAhead); i++) {
				expect(result.has(i)).toBe(true);
			}
			for (const i of result) {
				expect(i).toBeGreaterThanOrEqual(Math.max(0, current - 2));
				expect(i).toBeLessThanOrEqual(Math.min(last, current + prefetchAhead));
				if (i === current - 2) expect(observed).toContain(i);
			}
		}
	);
});

it('gates unsettled upscaled scroll pages so current mounts first and prefetched pages mount once settled', () => {
	const urlFor = (i: number) => `/api/archives/1/pages/${i}?v=1&upscale=1`;
	const allUpscaled = () => true;
	const observed = new Set([3, 4, 5, 6, 7, 8]);

	// While current (5) is unsettled, neither current - 1 (4) nor forward pages (6..10) mount early.
	expect(upscaleScrollMountWindow(observed, 5, 20, 5, allUpscaled, urlFor, new Set())).toEqual(
		new Set([5])
	);

	// Once current (5) and prefetched page 6 settle, behind pages (3, 4) and settled forward page (6) mount;
	// unsettled forward pages (7..10) remain gated until the ordered prefetch queue finishes them.
	const settled = new Set([urlFor(5), urlFor(6)]);
	expect(upscaleScrollMountWindow(observed, 5, 20, 5, allUpscaled, urlFor, settled)).toEqual(
		new Set([3, 4, 5, 6])
	);

	// Non-upscaled high-res pages within the window still mount immediately without gating.
	expect(
		upscaleScrollMountWindow(observed, 5, 20, 2, (i) => i !== 7, urlFor, new Set())
	).toEqual(new Set([5, 7]));
});
