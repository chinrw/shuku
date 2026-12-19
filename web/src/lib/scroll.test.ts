import { expect, it } from 'vitest';
import { forAll } from './prop.test-util';
import { ScrollPosition, scrollWindow, upscaleScrollMountWindow } from './scroll';
import { scrollUpscalePrefetchQueue } from './upscale';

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

it('keeps every visible page mounted independently of the upscale lookahead', () => {
	forAll(
		'upscale-scroll-window',
		(rng) => {
			const last = rng.int(0, 100);
			const first = rng.int(0, last);
			const bottom = rng.int(first, last);
			return { last, first, bottom, current: rng.int(first, bottom), ahead: rng.pick([0, 1, 2, 3, 5]) };
		},
		({ last, first, bottom, current, ahead }) => {
			const pages = Array.from({ length: last + 1 }, (_, i) => i);
			const visible = new Set(pages.slice(first, bottom + 1).reverse());
			const queue = scrollUpscalePrefetchQueue(visible, current, last, ahead);
			expect(queue).toEqual(pages.slice(bottom + 1, bottom + 1 + ahead));
			expect(upscaleScrollMountWindow(visible, current, queue, () => true, String, new Set()))
				.toEqual(visible);
		}
	);
});

it('gates offscreen upscales until prefetch settles and mounts jumps immediately', () => {
	const urlFor = (i: number) => `page-${i}`;
	const visible = new Set([5, 6]);
	const queue = scrollUpscalePrefetchQueue(visible, 5, 9, 5);
	expect(queue).toEqual([7, 8, 9]);
	const mounted = upscaleScrollMountWindow(
		visible, 5, queue, (i) => i !== 8, urlFor, new Set([urlFor(4), urlFor(7)])
	);
	expect(mounted).toEqual(new Set([4, 5, 6, 7, 8]));
	const jumped = scrollUpscalePrefetchQueue(visible, 1, 9, 2);
	expect(jumped).toEqual([]);
	expect(upscaleScrollMountWindow(visible, 1, jumped, () => true, urlFor, new Set()))
		.toEqual(new Set([1, 5, 6]));
});
