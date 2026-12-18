type ImageSlot = Pick<HTMLElement, 'offsetTop' | 'scrollIntoView'>;
type Viewport = Pick<HTMLElement, 'scrollTop' | 'clientHeight' | 'scrollHeight'>;

/** 滚动视图的位置按占位元素算，图片换档、转正或调整窗口后仍读实际布局。 */
export class ScrollPosition {
	// 定位后跟随目标页：前面的图片转正或窗口变宽时，浏览器会自动调整 scrollTop 保持这页不动。
	#anchor: ImageSlot | number = 0;

	constructor(
		private readonly view: Viewport,
		private readonly slots: readonly ImageSlot[]
	) {}

	/** 初次定位和主动跳页都可能触发异步 scroll，不能再用屏幕中线覆盖指定页。 */
	jump(index: number) {
		this.#anchor = this.slots[index];
		this.#anchor.scrollIntoView();
	}

	/** 只有真的滚动过才改进度。窗口变高时，浏览器也会把原位置钳到新的底端。 */
	middle(): number | null {
		const { scrollTop, clientHeight, scrollHeight } = this.view;
		const end = scrollHeight - clientHeight;
		const before = typeof this.#anchor === 'number' ? this.#anchor : this.#anchor.offsetTop;
		const top = Math.min(Math.max(scrollTop, 0), end);
		// offsetTop 是整数，scrollTop 可能带小数。
		if (Math.abs(top - Math.min(before, end)) < 1) return null;
		this.#anchor = top;
		return this.#boundary(top + clientHeight / 2, false) - 1;
	}

	/** 通常按视口上沿定位；末尾多张短图可能都只能滚到同一个位置，这时按选中的页码走。 */
	adjacent(current: number, direction: 1 | -1): number | null {
		const { scrollTop, scrollHeight, clientHeight } = this.view;
		const end = scrollHeight - clientHeight;
		let target: number;
		if (scrollTop >= end - 1 && this.slots[current].offsetTop >= end - 1) {
			target = current + direction;
		} else {
			const edge = this.#boundary(scrollTop + direction, direction < 0);
			target = direction > 0 ? edge : edge - 1;
		}
		return this.slots[target] ? target : null;
	}

	// 页顶从上到下单调不减。正翻找严格大于上沿 + 1 的第一张，倒翻找严格小于上沿 - 1 的最后一张。
	#boundary(y: number, inclusive: boolean) {
		let lo = 0;
		let hi = this.slots.length;
		while (lo < hi) {
			const mid = Math.floor((lo + hi) / 2);
			const top = this.slots[mid].offsetTop;
			if (inclusive ? top >= y : top > y) hi = mid;
			else lo = mid + 1;
		}
		return lo;
	}
}

/** 观察器覆盖整个视口附近；主动跳到远处时，不等观察器回调就装入目标页及前后四页。 */
export function scrollWindow(observed: ReadonlySet<number>, current: number, last: number) {
	const next = new Set(observed);
	for (let i = Math.max(0, current - 4); i <= Math.min(last, current + 4); i++) next.add(i);
	return next;
}

/**
 * 超分开启时的滚动挂载窗口：将当前页之后的预挂载严格限制在 `prefetchAhead` 页内，
 * 避免 150% 观察器边距把大量后续页一股脑排进单并发 GPU 队列；当前页之前最多保留 1 页
 * （以及仍在视口附近且在 `current - 2` 以内的已观察页）。
 */
export function upscaleScrollWindow(
	observed: ReadonlySet<number>,
	current: number,
	last: number,
	prefetchAhead: number
) {
	const next = new Set<number>();
	if (last < 0) return next;
	const ahead = Math.max(0, Math.floor(prefetchAhead));
	const from = Math.max(0, current - 1);
	const to = Math.min(last, current + ahead);
	for (let i = from; i <= to; i++) next.add(i);
	const minObserved = Math.max(0, current - 2);
	const maxObserved = Math.min(last, current);
	for (const i of observed) {
		if (i >= minObserved && i <= maxObserved) next.add(i);
	}
	return next;
}

/**
 * 超分开启时的滚动实际挂载集合：
 * - 当前页总是立即挂载，确保优先拿到 GPU/CPU 算力；
 * - 无需超分的高清页或已经完成预超分缓存的页直接挂载；
 * - 未预热完成的后续超分页由滚动预取队列按并发度顺序预热，完成后再无感挂入 DOM，
 *   避免 `current - 1` 抢占算力锁或同时发出 6+ 请求打满 HTTP/1.1 连接上限。
 */
export function upscaleScrollMountWindow(
	observed: ReadonlySet<number>,
	current: number,
	last: number,
	prefetchAhead: number,
	isUpscaled: (index: number) => boolean,
	urlFor: (index: number) => string,
	settledUrls: ReadonlySet<string>
) {
	const window = upscaleScrollWindow(observed, current, last, prefetchAhead);
	const next = new Set<number>();
	if (last < 0) return next;
	const currentReady =
		current < 0 || current > last || !isUpscaled(current) || settledUrls.has(urlFor(current));
	for (const i of window) {
		if (i === current || !isUpscaled(i) || settledUrls.has(urlFor(i))) {
			next.add(i);
		} else if (i < current && currentReady) {
			next.add(i);
		}
	}
	return next;
}
