export type PageDimensions = { width: number; height: number };

/** 浏览器转正了图片时对调原图宽高，不把下载档位的像素数当成原图分辨率。 */
export function originalDimensions(file: PageDimensions, display: PageDimensions): PageDimensions {
	const rotated = (file.width - file.height) * (display.width - display.height) < 0;
	return rotated ? { width: file.height, height: file.width } : file;
}

const wide = (page: PageDimensions) => page.width > page.height;

/** 竖屏拆跨页的最小宽高比（1.2 = 6/5）：避开近方形或略宽的单页，同时覆盖窄开本双页合扫。 */
export const SPLIT_MIN_RATIO = 1.2;

/** 图片是否宽到适合在竖屏拆成左右两屏。 */
export function isSplittableSpread(page: PageDimensions | undefined): boolean {
	return Boolean(page && page.height > 0 && page.width * 5 >= page.height * 6);
}

/** 双页分组只关心横竖；缩图取整改变了长宽比时，沿用原分组和预取队列。 */
export function withPageOrientation(pages: PageDimensions[], index: number, size: PageDimensions) {
	if (wide(pages[index]) === wide(size)) return pages;
	const next = pages.slice();
	next[index] = size;
	return next;
}

/**
 * 双页模式下每一屏显示的页码。封面单独一屏；宽大于高的页面本身就是跨页图，
 * 也单独一屏；其余相邻两页成对。
 */
export function buildSpreads(pages: PageDimensions[]): number[][] {
	const spreads: number[][] = [];
	let index = 0;
	while (index < pages.length) {
		const pairable =
			index > 0 && index + 1 < pages.length && !wide(pages[index]) && !wide(pages[index + 1]);
		spreads.push(pairable ? [index, index + 1] : [index]);
		index += pairable ? 2 : 1;
	}
	return spreads;
}

/** 竖屏拆页时在屏幕上显示的半边；普通单页、略宽单页和尺寸未知的坏页保持整张。 */
export function pageHalf(page: PageDimensions | undefined, splitPortrait: boolean, rtl: boolean, second: boolean) {
	if (!splitPortrait || !isSplittableSpread(page)) return null;
	return rtl !== second ? 'right' : 'left';
}

/** 正翻先看完当前跨页，倒翻进入上一张跨页时从后半张开始。 */
export function turnPage(
	current: number, second: boolean, delta: number, adjacent: number | undefined,
	isSplit: (index: number) => boolean
) {
	if (isSplit(current) && (delta > 0 ? !second : second)) {
		return { page: current, second: !second };
	}
	if (adjacent === undefined) return null;
	return { page: adjacent, second: delta < 0 && isSplit(adjacent) };
}
