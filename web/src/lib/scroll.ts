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
		const slot = this.slots[index];
		if (!slot) return;
		this.#anchor = slot;
		slot.scrollIntoView();
	}

	/** 只有真的滚动过才改进度。窗口变高时，浏览器也会把原位置钳到新的底端。 */
	middle(): number | null {
		if (this.slots.length === 0) return null;
		const { scrollTop, clientHeight, scrollHeight } = this.view;
		const end = Math.max(0, scrollHeight - clientHeight);
		const before = typeof this.#anchor === 'number' ? this.#anchor : this.#anchor.offsetTop;
		const top = Math.min(Math.max(scrollTop, 0), end);
		// offsetTop 是整数，scrollTop 可能带小数。
		if (Math.abs(top - Math.min(before, end)) < 1) return null;
		this.#anchor = top;
		return Math.max(0, this.#boundary(top + clientHeight / 2, false) - 1);
	}

	/** 通常按视口上沿定位；末尾多张短图可能都只能滚到同一个位置，这时按选中的页码走。 */
	adjacent(current: number, direction: 1 | -1): number | null {
		if (this.slots.length === 0) return null;
		const { scrollTop, scrollHeight, clientHeight } = this.view;
		const end = Math.max(0, scrollHeight - clientHeight);
		let target: number;
		if (scrollTop >= end - 1 && (this.slots[current]?.offsetTop ?? 0) >= end - 1) {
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
export function scrollWindow(
	observed: ReadonlySet<number>,
	current: number,
	last: number,
	visible?: ReadonlySet<number>
) {
	const next = new Set(observed);
	if (visible) {
		for (const i of visible) next.add(i);
	}
	for (let i = Math.max(0, current - 4); i <= Math.min(last, current + 4); i++) next.add(i);
	return next;
}
