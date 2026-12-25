import { expect, it } from 'vitest';
import { forAll } from './prop.test-util';
import { ScrollPosition, scrollWindow } from './scroll';
import {
	progressiveDisplayUrl,
	scrollForwardRemainingBudget,
	scrollUpscaleAnchor,
	scrollUpscalePrefetchQueue,
	scrollVisibleUpscaleOrder
} from './upscale';

function reader(heights: number[], clientHeight: number, header = 0) {
	const scrollHeight = Math.max(clientHeight, header + heights.reduce((sum, height) => sum + height, 0));
	const view = { scrollTop: 0, clientHeight, scrollHeight };
	let offset = header;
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

it('clamps middle() to 0 and keeps jump(0)/adjacent(0, -1) safe when a header precedes slots[0]', () => {
	// Tall header relative to viewport: at scrollTop = 0, midpoint (50) is above slots[0].offsetTop (120).
	const { view, slots, position } = reader([600, 600, 600], 100, 120);
	expect(slots[0].offsetTop).toBe(120);
	position.jump(0);
	expect(view.scrollTop).toBe(120);
	expect(position.middle()).toBeNull();
	expect(position.adjacent(0, -1)).toBeNull();

	// Scrolling up to reveal the top header must clamp middle() to 0 (never -1) and keep adjacent(0, -1) null.
	view.scrollTop = 0;
	expect(position.middle()).toBe(0);
	expect(position.middle()).toBeNull();
	expect(position.adjacent(0, -1)).toBeNull();

	// Explicit jump(0) anchors back cleanly onto slots[0] without reporting a scroll progress change.
	position.jump(0);
	expect(view.scrollTop).toBe(120);
	expect(position.middle()).toBeNull();

	// Short book fitting inside one viewport with a top header still navigates all pages cleanly.
	const short = reader([120, 100, 90], 800, 56);
	short.position.jump(0);
	expect(short.view.scrollTop).toBe(0);
	expect(short.position.middle()).toBeNull();
	expect(short.position.adjacent(0, -1)).toBeNull();
	expect(short.position.adjacent(0, 1)).toBe(1);
	expect(short.position.adjacent(1, 1)).toBe(2);
	expect(short.position.adjacent(2, 1)).toBeNull();
	expect(short.position.adjacent(2, -1)).toBe(1);
	expect(short.position.adjacent(1, -1)).toBe(0);

	// Arbitrary non-zero headers never produce negative middle() or out-of-range adjacent() indices.
	forAll(
		'scroll-header-offset',
		(rng) => ({
			header: rng.int(1, 240),
			heights: rng.array(1, 30, (r) => r.int(10, 400)),
			height: rng.int(40, 800),
			offset: rng.int(0, 10_000) / 4
		}),
		({ header, heights, height, offset }) => {
			const ctx = reader(heights, height, header);
			ctx.position.jump(0);
			expect(ctx.position.middle()).toBeNull();
			expect(ctx.position.adjacent(0, -1)).toBeNull();
			const top = Math.min(offset, ctx.view.scrollHeight - ctx.view.clientHeight);
			ctx.view.scrollTop = top;
			const raw = ctx.slots.findLastIndex((slot) => slot.offsetTop <= top + height / 2);
			const expected = Math.max(0, raw);
			const initial = Math.min(ctx.slots[0].offsetTop, ctx.view.scrollHeight - ctx.view.clientHeight);
			expect(ctx.position.middle()).toBe(Math.abs(top - initial) < 1 ? null : expected);
			const prev = ctx.position.adjacent(0, -1);
			if (prev !== null) expect(prev).toBeGreaterThanOrEqual(0);
			ctx.position.jump(heights.length - 1);
			expect(ctx.position.adjacent(heights.length - 1, 1)).toBeNull();
		}
	);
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

it('mounts full nearby buffer beyond the 5-page upscale prefetch cap while keeping ?upscale=1 strictly bounded', () => {
	const nearby = new Set(Array.from({ length: 18 }, (_, i) => i + 2)); // 18 pages in 150% viewport buffer
	const visible = new Set([5, 6]);
	const mounted = scrollWindow(nearby, 5, 30, visible);
	// Every nearby page and ±4 buffer around current is mounted immediately (not capped at 0/1/2/3/5).
	for (let i = 1; i <= 19; i++) expect(mounted.has(i)).toBe(true);

	// Meanwhile, actual upscaling targets stay strictly limited to visible + upscalePrefetch.
	const ready = new Set<string>();
	const visibleOrder = scrollVisibleUpscaleOrder(visible, 5);
	const prefetchQueue = scrollUpscalePrefetchQueue(visible, 5, 30, 2);
	expect(visibleOrder).toEqual([5, 6]);
	expect(prefetchQueue).toEqual([7, 8]);

	// Mounted offscreen pages (e.g. 9..19) display normal URLs and never request ?upscale=1.
	for (const index of mounted) {
		const normal = `/p/${index}?v=1`;
		const upscaled = `/p/${index}?v=1&upscale=1`;
		expect(progressiveDisplayUrl(true, normal, upscaled, ready)).toBe(normal);
	}
});

it('keeps visible pages mounted even when prefetch is off and suppresses upscale queues mid-jump', () => {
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
			const mounted = scrollWindow(new Set(), current, last, visible);
			for (const i of visible) expect(mounted.has(i)).toBe(true);
			expect(scrollVisibleUpscaleOrder(visible, current)[0]).toBe(current);
		}
	);

	// After a jump where current is not yet in the stale visible set, mount current ± 4 immediately
	// for fast original loading while holding off upscale queues until the observer catches up.
	const staleVisible = new Set([15, 16]);
	expect(scrollUpscaleAnchor(staleVisible, 1, 1)).toBeNull();
	expect(scrollUpscalePrefetchQueue(staleVisible, 1, 20, 3)).toEqual([]);
	expect(scrollVisibleUpscaleOrder(staleVisible, 1)).toEqual([]);
	expect(scrollWindow(new Set(), 1, 20, staleVisible)).toEqual(new Set([0, 1, 2, 3, 4, 5, 15, 16]));

	// Layout shift (e.g. widening webtoonWidth) moves scrollVisible off current while jumpingTo is null:
	// scrollUpscaleAnchor picks the closest visible page so upscaling never deadlocks on a spinner.
	const shiftedVisible = new Set([2, 3]);
	const anchor = scrollUpscaleAnchor(shiftedVisible, 5, null);
	expect(anchor).toBe(3);
	expect(scrollVisibleUpscaleOrder(shiftedVisible, anchor!)).toEqual([3, 2]);
	expect(scrollUpscalePrefetchQueue(shiftedVisible, anchor!, 20, 2)).toEqual([4, 5]);
	expect(scrollForwardRemainingBudget(shiftedVisible, anchor!, 4, true, 3)).toBe(2);
});
